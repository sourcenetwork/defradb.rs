use std::borrow::Cow;
use std::ops::ControlFlow;

use rapidhash::{HashMapExt, RapidHashMap};
use sqlparser::ast::{
    visit_expressions_mut, BinaryOperator, CastKind, DataType, DuplicateTreatment, Expr,
    FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Ident, JoinConstraint,
    JoinOperator, ObjectName, Query, Select, SelectItem, SetExpr, TableFactor, UnaryOperator,
    Value, Visit, Visitor,
};

use crate::error::PgCompatError;

use super::aggregate;
use super::expr::peel_nested;
use super::{object_name_to_string, AggFunc, AggregateExpr, JoinType};

#[derive(Debug, PartialEq)]
pub struct JoinPlan {
    // SQL aliases identify slots, not collections: a self join has two slots.
    pub tables: Vec<String>,
    pub qualifiers: Vec<String>,
    pub joins: Vec<JoinClause>,
    // Bind WHERE against the same schema snapshot as the join keys.
    pub(crate) predicate: Option<Box<Expr>>,
    explicit: Vec<bool>,
    pub limit: usize,
    pub offset: usize,
    pub projection: Vec<JoinItem>,
    // Keep input field spelling; only the output-alias fallback folds case.
    pub group_columns: Vec<(JoinColumn, Option<String>)>,
}

impl JoinPlan {
    pub(crate) fn predicate_table(&self, expr: &Expr) -> crate::Result<Option<JoinTable>> {
        qualifier(
            expr,
            Names {
                tables: &self.tables,
                qualifiers: &self.qualifiers,
                explicit: &self.explicit,
            },
            false,
        )
    }

    pub(crate) fn grouped(&self) -> bool {
        !self.group_columns.is_empty()
            || self
                .projection
                .iter()
                .any(|item| matches!(item, JoinItem::Aggregate { .. }))
    }
}

#[derive(Debug, PartialEq)]
pub struct JoinClause {
    pub join_type: JoinType,
    pub left: JoinColumn,
    pub right: JoinColumn,
}

// A base name can still resolve when the relation has an alias. Keep
// which spelling matched so diagnostics can use the original reference.
#[derive(Debug, PartialEq)]
pub enum JoinTable {
    Qualifier(usize),
    BaseName(usize),
    Public(usize),
    PublicAlias(usize),
    // WHERE must be checked before ON, including invalid ON qualifiers.
    Missing(String),
    Ambiguous(String),
}

impl JoinTable {
    pub(crate) fn slot(&self) -> usize {
        match self {
            Self::Qualifier(slot)
            | Self::BaseName(slot)
            | Self::Public(slot)
            | Self::PublicAlias(slot) => *slot,
            Self::Missing(_) | Self::Ambiguous(_) => unreachable!("unbound JOIN qualifier"),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct JoinColumn {
    pub table: Option<JoinTable>,
    pub field: String,
}

impl JoinColumn {
    pub(crate) fn slot(&self) -> usize {
        self.table
            .as_ref()
            .expect("JOIN column bound before the walk")
            .slot()
    }
}

#[derive(Debug, PartialEq)]
pub enum JoinItem {
    Wildcard(Option<usize>),
    Column {
        source: JoinColumn,
        alias: String,
    },
    Aggregate {
        table: Option<JoinTable>,
        expr: AggregateExpr,
        explicit_alias: bool,
    },
}

pub(super) fn has_joins(select: &Select) -> bool {
    select.from.iter().any(|from| {
        !from.joins.is_empty() || matches!(from.relation, TableFactor::NestedJoin { .. })
    })
}

fn unsupported_clause(query: &Query) -> Option<&'static str> {
    if query.order_by.is_some() {
        Some("ORDER BY")
    } else if query.fetch.is_some() {
        Some("FETCH")
    } else if !query.limit_by.is_empty() {
        Some("LIMIT BY")
    } else if !query.locks.is_empty() || query.for_clause.is_some() {
        Some("FOR")
    } else if query.settings.is_some() {
        Some("SETTINGS")
    } else if query.format_clause.is_some() {
        Some("FORMAT")
    } else {
        None
    }
}

fn page(query: &Query) -> crate::Result<(usize, usize)> {
    let size = |expr: Option<&Expr>, default| {
        let Some(expr) = expr else {
            return Ok(default);
        };
        let unsupported = || {
            PgCompatError::UnsupportedSql(format!("unsupported LIMIT/OFFSET expression: {expr}"))
        };
        let invalid = || PgCompatError::UnsupportedSql(format!("invalid LIMIT/OFFSET: {expr}"));
        let mut operand = expr;
        let mut max = None;
        let mut minus = false;
        let text = loop {
            operand = match peel_nested(operand) {
                Expr::Cast {
                    kind: CastKind::Cast | CastKind::DoubleColon,
                    expr: inner,
                    data_type,
                    ..
                } => {
                    let ceiling = match data_type {
                        DataType::SmallInt(None) | DataType::Int2(None) => i64::from(i16::MAX),
                        DataType::Int(None) | DataType::Integer(None) | DataType::Int4(None) => {
                            i64::from(i32::MAX)
                        }
                        DataType::BigInt(None) | DataType::Int8(None) => i64::MAX,
                        _ => return Err(unsupported()),
                    };
                    max = Some(ceiling.min(max.unwrap_or(i64::MAX)));
                    inner
                }
                Expr::UnaryOp {
                    op: UnaryOperator::Plus,
                    expr,
                } => expr,
                Expr::UnaryOp {
                    op: UnaryOperator::Minus,
                    expr,
                } => {
                    // Only NULL survives a minus, even when signs are nested.
                    minus = true;
                    expr
                }
                Expr::Value(value) => match &value.value {
                    Value::Null => return Ok(default),
                    Value::Number(text, _) | Value::SingleQuotedString(text) if !minus => {
                        break text
                    }
                    _ => return Err(unsupported()),
                },
                _ => return Err(unsupported()),
            };
        };
        match text.parse::<i64>() {
            Ok(value) if max.is_some_and(|max| value > max) => Err(invalid()),
            Ok(value) => usize::try_from(value).map_err(|_| unsupported()),
            Err(e) if max.is_some() && *e.kind() == std::num::IntErrorKind::PosOverflow => {
                Err(invalid())
            }
            Err(_) => Err(unsupported()),
        }
    };
    let limit = size(query.limit.as_ref(), usize::MAX)?;
    let offset = size(query.offset.as_ref().map(|o| &o.value), 0)?;
    Ok((limit, offset))
}

// Reject ordering anywhere in a parenthesized join before resolving names,
// including those in the innermost query. A bad page also precedes lookup.
pub(super) fn validate_outer_query(query: &Query) -> crate::Result<()> {
    let mut level = query;
    loop {
        if level.order_by.is_some() || level.fetch.is_some() {
            return Err(PgCompatError::UnsupportedSql(
                "ORDER BY or FETCH with parenthesized JOIN".into(),
            ));
        }
        let SetExpr::Query(inner) = level.body.as_ref() else {
            break;
        };
        level = inner;
    }
    if let SetExpr::Select(select) = level.body.as_ref() {
        validate_with(query, select)?;
    }
    page(query)?;
    Ok(())
}

impl JoinPlan {
    // The outer page sees only rows left by the inner page, not the base join.
    pub(super) fn apply_outer_page(&mut self, query: &Query) -> crate::Result<()> {
        if let Some(clause) = unsupported_clause(query) {
            return Err(PgCompatError::UnsupportedSql(format!(
                "{clause} with parenthesized JOIN"
            )));
        }
        let (limit, offset) = page(query)?;
        let skip = offset.min(self.limit);
        self.offset = self.offset.saturating_add(skip);
        if self.limit != usize::MAX {
            self.limit -= skip;
        }
        self.limit = self.limit.min(limit);
        Ok(())
    }
}

pub(crate) fn involves_join(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select.from.len() > 1 || has_joins(select),
        SetExpr::Query(query) => involves_join(&query.body),
        SetExpr::SetOperation { left, right, .. } => involves_join(left) || involves_join(right),
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn describe_plan(sql: &str) -> crate::Result<Option<JoinPlan>> {
    match super::dml::describe_target(sql)? {
        super::dml::DescribeTarget::Join(plan) => Ok(Some(plan)),
        _ => Ok(None),
    }
}

// A numeric stand-in is valid under unary signs but not for a cast to
// text or boolean. Keep the cast so Describe still validates its target.
struct DescribeValues;

impl sqlparser::ast::VisitorMut for DescribeValues {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        let mut inner = match expr {
            Expr::Cast {
                data_type:
                    DataType::Text
                    | DataType::Varchar(_)
                    | DataType::CharacterVarying(_)
                    | DataType::CharVarying(_)
                    | DataType::Boolean,
                expr,
                ..
            } => expr.as_mut(),
            Expr::Value(value) if matches!(value.value, Value::Placeholder(_)) => {
                value.value = Value::Number("0".into(), false);
                return ControlFlow::Continue(());
            }
            _ => return ControlFlow::Continue(()),
        };
        while let Expr::Nested(expr) = inner {
            inner = expr;
        }
        if let Expr::Value(value) = inner {
            if matches!(value.value, Value::Placeholder(_)) {
                value.value = Value::Null;
            }
        }
        ControlFlow::Continue(())
    }
}

/// Describe has no bound values. Use NULL for page parameters (even under
/// unary minus) and check filter shapes without editing SQL text.
pub(super) fn describe_query(query: &mut Query) -> crate::Result<Option<JoinPlan>> {
    if !involves_join(&query.body) {
        return Ok(None);
    }
    let mut level = &mut *query;
    loop {
        for bound in [
            level.limit.as_mut(),
            level.offset.as_mut().map(|o| &mut o.value),
        ]
        .into_iter()
        .flatten()
        {
            let _ = visit_expressions_mut(bound, |expr| {
                if let Expr::Value(value) = expr {
                    if matches!(value.value, Value::Placeholder(_)) {
                        value.value = Value::Null;
                    }
                }
                ControlFlow::<()>::Continue(())
            });
        }
        let SetExpr::Query(inner) = level.body.as_mut() else {
            break;
        };
        level = inner;
    }
    let _ = sqlparser::ast::VisitMut::visit(query, &mut DescribeValues);
    match super::dml::translate_query(query, None)? {
        super::SqlStatement::Join(plan) => Ok(Some(plan)),
        super::SqlStatement::SetOperation {
            left_query,
            right_query,
            ..
        } => {
            super::set_ops::operands(&left_query, &right_query)?;
            Ok(None)
        }
        _ => Ok(None),
    }
}

// Fold SQL aliases, never the Defra collection or field names.
fn alias_name(ident: &Ident) -> Cow<'_, str> {
    if ident.quote_style.is_none() && ident.value.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(ident.value.to_ascii_lowercase())
    } else {
        Cow::Borrowed(&ident.value)
    }
}

fn is_public(schema: &Ident) -> bool {
    schema.value == "public"
        || (schema.quote_style.is_none() && schema.value.eq_ignore_ascii_case("public"))
}

fn relation_name(name: &ObjectName) -> crate::Result<&Ident> {
    match name.0.as_slice() {
        [table] => table.as_ident(),
        [schema, table] if schema.as_ident().is_some_and(is_public) => table.as_ident(),
        _ => None,
    }
    .ok_or_else(|| PgCompatError::MissingRelation(object_name_to_string(name)))
}

struct ReadOnlyCte;

impl Visitor for ReadOnlyCte {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        // The visitor descends into parentheses, nested WITHs and subqueries.
        // Set operands without parentheses have no Query node of their own.
        fn check_body(body: &SetExpr) -> ControlFlow<()> {
            match body {
                SetExpr::Select(select) if select.into.is_none() => ControlFlow::Continue(()),
                SetExpr::Values(_) | SetExpr::Query(_) => ControlFlow::Continue(()),
                SetExpr::SetOperation { left, right, .. } => {
                    check_body(left)?;
                    check_body(right)
                }
                _ => ControlFlow::Break(()),
            }
        }
        check_body(&query.body)
    }
}

// An unused read-only CTE does not affect the join. Never mistake a
// reference to a CTE for a collection with the same name.
fn validate_with(query: &Query, select: &Select) -> crate::Result<()> {
    let Some(with) = &query.with else {
        return Ok(());
    };
    for cte in &with.cte_tables {
        let name = alias_name(&cte.alias.name);
        let referenced = select.from.iter().any(|from| {
            std::iter::once(&from.relation)
                .chain(from.joins.iter().map(|join| &join.relation))
                .any(|relation| match relation {
                    TableFactor::Table { name: table, .. } if table.0.len() == 1 => table.0[0]
                        .as_ident()
                        .is_some_and(|ident| alias_name(ident) == name),
                    _ => false,
                })
        });
        if referenced || cte.query.visit(&mut ReadOnlyCte).is_break() {
            return Err(PgCompatError::UnsupportedSql("WITH with JOIN".into()));
        }
    }
    Ok(())
}

pub(super) fn translate_join(select: &Select, query: &Query) -> crate::Result<JoinPlan> {
    let [from] = select.from.as_slice() else {
        return Err(PgCompatError::UnsupportedSql(
            "exactly one FROM table is required".into(),
        ));
    };
    if select.distinct.is_some() {
        return Err(PgCompatError::UnsupportedSql(
            "DISTINCT on a JOIN is not supported".into(),
        ));
    }
    let unsupported = if select.into.is_some() {
        Some("SELECT INTO")
    } else if select.qualify.is_some() {
        Some("QUALIFY")
    } else if select.having.is_some() {
        Some("HAVING")
    } else {
        unsupported_clause(query)
    };
    if let Some(clause) = unsupported {
        return Err(PgCompatError::UnsupportedSql(format!("{clause} with JOIN")));
    }
    validate_with(query, select)?;
    let (limit, offset) = page(query)?;
    let mut tables = Vec::with_capacity(from.joins.len() + 1);
    let mut qualifiers = Vec::with_capacity(tables.capacity());
    let mut explicit = Vec::with_capacity(tables.capacity());
    for relation in std::iter::once(&from.relation).chain(from.joins.iter().map(|j| &j.relation)) {
        let TableFactor::Table {
            name,
            alias,
            args: None,
            sample,
            ..
        } = relation
        else {
            return Err(PgCompatError::UnsupportedSql(
                "only simple table references in JOIN".into(),
            ));
        };
        if sample.is_some() {
            return Err(PgCompatError::UnsupportedSql(
                "TABLESAMPLE with JOIN".into(),
            ));
        }
        if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
            return Err(PgCompatError::UnsupportedSql(
                "alias column list with JOIN".into(),
            ));
        }
        let table = super::graphql_name(&relation_name(name)?.value)?.to_owned();
        explicit.push(alias.is_some());
        qualifiers.push(
            alias
                .as_ref()
                .map_or_else(|| table.clone(), |a| alias_name(&a.name).into_owned()),
        );
        tables.push(table);
    }
    let mut aliases = RapidHashMap::with_capacity(qualifiers.len());
    for (name, &aliased) in qualifiers.iter().zip(&explicit) {
        if aliases
            .insert(name.as_str(), aliased)
            .is_some_and(|old| old || aliased)
        {
            return Err(PgCompatError::DuplicateAlias(name.clone()));
        }
    }
    let names = Names {
        tables: &tables,
        qualifiers: &qualifiers,
        explicit: &explicit,
    };
    let joins = from
        .joins
        .iter()
        .enumerate()
        .map(|(idx, join)| {
            parse_join_clause(
                join,
                Names {
                    tables: &tables[..idx + 2],
                    qualifiers: &qualifiers[..idx + 2],
                    explicit: &explicit[..idx + 2],
                },
            )
        })
        .collect::<Result<_, _>>()?;
    let group_columns: Vec<_> = match &select.group_by {
        GroupByExpr::Expressions(keys, modifiers) if modifiers.is_empty() => keys
            .iter()
            .map(|expr| {
                let folded = match peel_nested(expr) {
                    Expr::Identifier(id) => match alias_name(id) {
                        Cow::Owned(name) => Some(name),
                        Cow::Borrowed(_) => None,
                    },
                    _ => None,
                };
                let key = match peel_nested(expr) {
                    Expr::Identifier(_) => unchecked_column(expr, names, false)?,
                    _ => column(expr, names, false)?,
                };
                Ok((key, folded))
            })
            .collect::<crate::Result<_>>()?,
        _ => {
            return Err(PgCompatError::UnsupportedSql(format!(
                "{} with JOIN",
                select.group_by
            )))
        }
    };
    let mut projection = Vec::with_capacity(select.projection.len());
    for item in &select.projection {
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, None),
            SelectItem::ExprWithAlias { expr, alias } => {
                (expr, Some(alias_name(alias).into_owned()))
            }
            SelectItem::Wildcard(_) => {
                projection.push(JoinItem::Wildcard(None));
                continue;
            }
            SelectItem::QualifiedWildcard(
                sqlparser::ast::SelectItemQualifiedWildcardKind::ObjectName(name),
                _,
            ) => {
                let table = names.resolve(relation_name(name)?, None, false)?;
                projection.push(JoinItem::Wildcard(Some(table.slot())));
                continue;
            }
            _ => {
                return Err(PgCompatError::UnsupportedSql(
                    "expected a table wildcard".into(),
                ))
            }
        };
        let expr = peel_nested(expr);
        if let Expr::Function(func) = expr {
            let unsupported =
                || PgCompatError::UnsupportedSql(format!("unsupported JOIN aggregate: {expr}"));
            if aggregate::has_function_modifiers(func) {
                return Err(unsupported());
            }
            let (kind, _) = aggregate::aggregate_function(expr).ok_or_else(unsupported)?;
            let FunctionArguments::List(args) = &func.args else {
                return Err(unsupported());
            };
            let (table, field) = match args.args.as_slice() {
                [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] => {
                    let source = column(arg, names, false).map_err(|err| match err {
                        PgCompatError::UnsupportedSql(_) if !super::is_name_refusal(&err) => {
                            unsupported()
                        }
                        other => other,
                    })?;
                    (source.table, Some(source.field))
                }
                [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)]
                    if kind == AggFunc::Count && args.duplicate_treatment.is_none() =>
                {
                    (None, None)
                }
                _ => return Err(unsupported()),
            };
            let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
            let mut agg = aggregate::aggregate_expr(kind, field, distinct);
            let explicit_alias = alias.is_some();
            if let Some(name) = alias {
                agg.alias = name;
            }
            projection.push(JoinItem::Aggregate {
                table,
                expr: agg,
                explicit_alias,
            });
        } else {
            let source = column(expr, names, false)?;
            let alias = alias.unwrap_or_else(|| source.field.clone());
            projection.push(JoinItem::Column { source, alias });
        }
    }

    // An unqualified key that is the label of an output column is free text,
    // and only the column it labels reaches a request. Any other is a name.
    let is_label = |name: &str| {
        projection.iter().any(|item| match item {
            JoinItem::Column { alias, .. } => alias == name,
            JoinItem::Aggregate {
                expr,
                explicit_alias: true,
                ..
            } => expr.alias == name,
            _ => false,
        })
    };
    for (key, folded) in &group_columns {
        if key.table.is_none() && is_label(folded.as_deref().unwrap_or(&key.field)) {
            continue;
        }
        super::graphql_name(&key.field)?;
    }

    Ok(JoinPlan {
        tables,
        qualifiers,
        joins,
        predicate: select.selection.clone().map(Box::new),
        explicit,
        limit,
        offset,
        projection,
        group_columns,
    })
}

#[derive(Clone, Copy)]
struct Names<'query> {
    tables: &'query [String],
    qualifiers: &'query [String],
    explicit: &'query [bool],
}

impl Names<'_> {
    fn resolve(self, ident: &Ident, field: Option<&str>, on: bool) -> crate::Result<JoinTable> {
        // SQL aliases fold; Defra collection names do not. An explicit alias
        // shadows a base name even with a public qualifier.
        let alias = alias_name(ident);
        if let Some(slot) = self
            .qualifiers
            .iter()
            .zip(self.explicit)
            .position(|(name, &explicit)| explicit && name == alias.as_ref())
        {
            return Ok(JoinTable::Qualifier(slot));
        }
        let name = ident.value.as_str();
        let last = self.tables.len() - 1;
        if on && !self.explicit[last] && self.tables[last] == name {
            return Ok(JoinTable::Qualifier(last));
        }
        // Prefer an unaliased occurrence over an aliased collection with
        // that name. Bare repeats are allowed for wildcard projections.
        for aliased in [false, true] {
            let mut matches = self
                .tables
                .iter()
                .enumerate()
                .filter(|(slot, table)| self.explicit[*slot] == aliased && *table == name);
            if let Some((slot, _)) = matches.next() {
                if matches.next().is_some() {
                    let field = field.unwrap_or("*");
                    return Err(PgCompatError::AmbiguousColumn(format!("{name}.{field}")));
                }
                return Ok(if aliased {
                    JoinTable::BaseName(slot)
                } else {
                    JoinTable::Qualifier(slot)
                });
            }
        }
        if field.is_none() {
            Err(PgCompatError::MissingRelation(name.to_owned()))
        } else {
            Err(PgCompatError::MissingFromEntry(name.to_owned()))
        }
    }
}

fn qualifier(expr: &Expr, names: Names<'_>, on: bool) -> crate::Result<Option<JoinTable>> {
    match peel_nested(expr) {
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
            let (field, path) = parts.split_last().unwrap();
            let name = match path {
                [name] => name,
                [schema, name] if is_public(schema) => name,
                _ => {
                    let path = path.iter().map(|p| p.value.as_str()).collect::<Vec<_>>();
                    return Err(PgCompatError::MissingFromEntry(path.join(".")));
                }
            };
            let table = names.resolve(name, Some(&field.value), on)?;
            Ok(Some(if path.len() > 1 {
                let slot = table.slot();
                if matches!(table, JoinTable::Qualifier(_)) && names.explicit[slot] {
                    JoinTable::PublicAlias(slot)
                } else {
                    JoinTable::Public(slot)
                }
            } else {
                table
            }))
        }
        _ => Ok(None),
    }
}

fn column(expr: &Expr, names: Names<'_>, on: bool) -> crate::Result<JoinColumn> {
    let column = unchecked_column(expr, names, on)?;
    super::graphql_name(&column.field)?;
    Ok(column)
}

/// A column as written, its name not yet held to be a GraphQL name: a key of
/// a `GROUP BY` may be the label of an output column, which is free text.
fn unchecked_column(expr: &Expr, names: Names<'_>, on: bool) -> crate::Result<JoinColumn> {
    let field = match peel_nested(expr) {
        Expr::Identifier(ident) => &ident.value,
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => &parts.last().unwrap().value,
        _ => {
            return Err(PgCompatError::UnsupportedSql(format!(
                "expected column, got: {expr}"
            )))
        }
    };
    let table = match qualifier(expr, names, on) {
        Err(PgCompatError::MissingFromEntry(name)) if on => Some(JoinTable::Missing(name)),
        Err(PgCompatError::AmbiguousColumn(name)) if on => Some(JoinTable::Ambiguous(name)),
        result => result?,
    };
    Ok(JoinColumn {
        table,
        field: field.clone(),
    })
}

fn parse_join_clause(
    join: &sqlparser::ast::Join,
    names: Names<'_>,
) -> Result<JoinClause, PgCompatError> {
    let (join_type, constraint) = match &join.join_operator {
        JoinOperator::Join(c) | JoinOperator::Inner(c) => (JoinType::Inner, c),
        JoinOperator::LeftOuter(c) | JoinOperator::Left(c) => (JoinType::Left, c),
        other => {
            return Err(PgCompatError::UnsupportedSql(format!(
                "unsupported JOIN type: {other:?}"
            )))
        }
    };
    let invalid = || PgCompatError::UnsupportedSql("only simple ON conditions supported".into());
    let JoinConstraint::On(expr) = constraint else {
        return Err(PgCompatError::UnsupportedSql(
            "only ON clause supported in JOIN".into(),
        ));
    };
    let Expr::BinaryOp {
        left,
        op: BinaryOperator::Eq,
        right,
    } = peel_nested(expr)
    else {
        return Err(invalid());
    };
    Ok(JoinClause {
        join_type,
        left: column(left, names, true)?,
        right: column(right, names, true)?,
    })
}

#[test]
fn empty_parse_has_no_description_or_translatable_statement() {
    for sql in ["", " ; -- no statement\n", "/* comment */"] {
        assert!(matches!(
            super::dml::describe_target(sql),
            Ok(super::dml::DescribeTarget::NoData)
        ));
        assert!(
            matches!(super::sql_to_graphql(sql), Err(PgCompatError::SqlParse(message)) if message == "empty query")
        );
    }
    assert!(matches!(
        super::dml::describe_target("SELECT ("),
        Err(PgCompatError::SqlParse(_))
    ));
}

#[test]
fn null_join_pages_are_omitted_even_when_bound() {
    let sql = "SELECT a.id FROM Accounts a JOIN Entries e ON a.id = e.owner";
    let plain = super::sql_to_graphql(sql).unwrap();
    let limited = super::sql_to_graphql(&format!("{sql} LIMIT 3 OFFSET 1")).unwrap();
    for (query, expected) in [
        (format!("{sql} LIMIT NULL OFFSET NULL"), &plain),
        (format!("{sql} LIMIT +NULL OFFSET +(NULL)"), &plain),
        (format!("{sql} LIMIT +NULL::bigint OFFSET + +NULL"), &plain),
        (format!("({sql}) LIMIT -NULL OFFSET +(-NULL)::int"), &plain),
        (format!("{sql} LIMIT ++3 OFFSET +1::smallint"), &limited),
        (
            format!("({sql}) LIMIT +3::smallint OFFSET (+ +1)::int"),
            &limited,
        ),
        (format!("({sql}) LIMIT +3 OFFSET +(1)"), &limited),
        (format!("({sql}) LIMIT ((NULL)) OFFSET (NULL)"), &plain),
        (
            format!("({sql}) LIMIT NULL::bigint OFFSET CAST(NULL AS bigint)"),
            &plain,
        ),
        (
            format!("{sql} LIMIT (NULL::int2)::integer OFFSET NULL::int4"),
            &plain,
        ),
        (
            format!("{sql} LIMIT NULL::smallint OFFSET NULL::int8"),
            &plain,
        ),
        (
            format!("({sql}) LIMIT (3::bigint)::smallint OFFSET ((1::smallint)::bigint)"),
            &limited,
        ),
        (format!("({sql}) LIMIT (3) OFFSET ((1))"), &limited),
        (
            format!("({sql} LIMIT NULL OFFSET NULL) LIMIT 3 OFFSET 1"),
            &limited,
        ),
        (
            format!("({sql} LIMIT 3 OFFSET 1) LIMIT NULL OFFSET NULL"),
            &limited,
        ),
    ] {
        assert_eq!(&super::sql_to_graphql(&query).unwrap(), expected);
        let described = describe_plan(&query).unwrap().unwrap();
        assert_eq!(&super::SqlStatement::Join(described), expected);
    }
    for (digits, ty) in [
        ("32767", "smallint"),
        ("2147483647", "integer"),
        ("9223372036854775807", "bigint"),
    ] {
        let query = format!("({sql}) LIMIT {digits}::{ty}");
        let expected = super::sql_to_graphql(&format!("{sql} LIMIT {digits}")).unwrap();
        assert_eq!(super::sql_to_graphql(&query).unwrap(), expected);
        let described = describe_plan(&query).unwrap().unwrap();
        assert_eq!(super::SqlStatement::Join(described), expected);
    }
    for bound in [
        "NULL::text",
        "CAST(NULL AS numeric)",
        "NULL::text::int",
        "TRY_CAST(NULL AS bigint)",
        "SAFE_CAST(NULL AS bigint)",
        "(32768::smallint)::bigint",
        "(40000::bigint)::smallint",
        "((40000::bigint)::smallint)::integer",
        "2147483648::int",
        "9223372036854775808::bigint",
        "5::text",
        "-1",
        "+-1",
        "+ +-1",
        "-(-1)",
        "+NULL::text",
        "-NULL::numeric",
    ] {
        let query = format!("({sql}) LIMIT {bound}");
        assert!(matches!(
            super::sql_to_graphql(&query),
            Err(PgCompatError::UnsupportedSql(_))
        ));
        assert!(matches!(
            describe_plan(&query),
            Err(PgCompatError::UnsupportedSql(_))
        ));
    }
    let typed = format!("({sql} LIMIT $1::bigint) OFFSET CAST($2 AS integer)");
    let described = describe_plan(&typed).unwrap().unwrap();
    let bound = super::substitute_params(&typed, &[None, None]);
    let super::SqlStatement::Join(ref expected) = plain else {
        panic!("expected a join")
    };
    assert_eq!(described.projection, expected.projection);
    assert_eq!(super::sql_to_graphql(&bound).unwrap(), plain);
    let bound = super::substitute_params(&typed, &[Some("5".into()), Some("1".into())]);
    assert_eq!(
        super::sql_to_graphql(&bound).unwrap(),
        super::sql_to_graphql(&format!("{sql} LIMIT 4 OFFSET 1")).unwrap()
    );
    assert!(describe_plan(&format!("{sql} LIMIT $1::text")).is_err());
    let prepared = format!("({sql} LIMIT ($1) OFFSET $2) LIMIT $3 OFFSET (($4))");
    let described = describe_plan(&prepared).unwrap().unwrap();
    let bound = super::substitute_params(&prepared, &[None, None, None, None]);
    let super::SqlStatement::Join(executed) = super::sql_to_graphql(&bound).unwrap() else {
        panic!("expected a join")
    };
    assert_eq!(described.projection, executed.projection);
    assert_eq!(super::SqlStatement::Join(executed), plain);
}

#[test]
fn signed_join_pages_check_casts_and_reject_non_null_minus() {
    let sql = "SELECT a.id FROM Accounts a JOIN Entries e ON a.id = e.owner";
    let plain = super::sql_to_graphql(sql).unwrap();
    for page in [
        "LIMIT +$1::bigint OFFSET +($1)",
        "LIMIT + +$1 OFFSET +CAST(+$1 AS integer)",
        "LIMIT -$1 OFFSET +(-$1)::int",
    ] {
        let query = format!("({sql}) {page}");
        assert_eq!(
            super::SqlStatement::Join(describe_plan(&query).unwrap().unwrap()),
            plain
        );
        let bound = super::substitute_params(&query, &[None]);
        assert_eq!(super::sql_to_graphql(&bound).unwrap(), plain);
    }
    for (page, binding, message) in [
        (
            "LIMIT +$1",
            "-1",
            "unsupported LIMIT/OFFSET expression: +-1",
        ),
        ("OFFSET -$1", "1", "unsupported LIMIT/OFFSET expression: -1"),
        (
            "LIMIT +$1::smallint",
            "40000",
            "invalid LIMIT/OFFSET: +40000::SMALLINT",
        ),
        (
            "OFFSET +($1::smallint)::bigint",
            "32768",
            "invalid LIMIT/OFFSET: +(32768::SMALLINT)::BIGINT",
        ),
        (
            "LIMIT +$1::bigint",
            "9223372036854775808",
            "invalid LIMIT/OFFSET: +9223372036854775808::BIGINT",
        ),
    ] {
        let query = format!("{sql} {page}");
        describe_plan(&query).unwrap().unwrap();
        let bound = super::substitute_params(&query, &[Some(binding.into())]);
        let expected = format!("unsupported SQL: {message}");
        assert_eq!(
            super::sql_to_graphql(&bound).unwrap_err().to_string(),
            expected
        );
        assert_eq!(describe_plan(&bound).unwrap_err().to_string(), expected);
    }
}

#[test]
fn join_qualifiers_preserve_collection_and_quoted_alias_case() {
    let sql = r#"SELECT A.*, "A".*, a.id, "A".owner
                 FROM Accounts A JOIN Entries "A" ON a.id = "A".owner"#;
    let plan = describe_plan(sql).unwrap().unwrap();
    assert_eq!(plan.tables, ["Accounts", "Entries"]);
    assert_eq!(plan.qualifiers, ["a", "A"]);
    assert_eq!(plan.projection[0], JoinItem::Wildcard(Some(0)));
    assert_eq!(plan.projection[1], JoinItem::Wildcard(Some(1)));
    assert_eq!(plan.joins[0].left.slot(), 0);
    assert_eq!(plan.joins[0].right.slot(), 1);
    assert_eq!(
        super::sql_to_graphql(sql).unwrap(),
        super::SqlStatement::Join(plan)
    );

    let plain = "SELECT Accounts.*, Entries.owner FROM Accounts JOIN Entries \
                 ON Accounts.id = Entries.owner";
    let public = r#"SELECT PUBLIC.Accounts.*, public.Entries.owner
                    FROM "public".Accounts JOIN public.Entries ON public.Accounts.id = Entries.owner"#;
    let qualified = describe_plan(public).unwrap().unwrap();
    let plain = describe_plan(plain).unwrap().unwrap();
    assert_eq!(qualified.tables, plain.tables);
    assert_eq!(qualified.joins[0].left.table, Some(JoinTable::Public(0)));
    assert_eq!(qualified.joins[0].left.slot(), plain.joins[0].left.slot());
}

#[test]
fn parenthesized_on_binds_the_same_columns() {
    let prefix = "SELECT a.id FROM Accounts a JOIN Entries e ON";
    let plain = super::sql_to_graphql(&format!("{prefix} a.id = e.owner")).unwrap();
    let nested = format!("{prefix} ((a.id = e.owner))");
    assert_eq!(super::sql_to_graphql(&nested).unwrap(), plain);
    assert_eq!(
        super::SqlStatement::Join(describe_plan(&nested).unwrap().unwrap()),
        plain
    );
}
