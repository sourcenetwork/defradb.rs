//! Admission and execution of the wire protocol's supported metadata reads.
mod array;
pub(crate) mod bind;
mod predicates;
mod source;

use sqlparser::ast::{
    Expr, FunctionArguments, Query, Select, SelectItem, SetExpr, Statement, Visit, Visitor,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer};
use std::ops::ControlFlow;

use super::expr::peel_nested;
use array::array_types_plan;
use bind::{ordering_of, projection_of, row_window};
use predicates::equalities_of;
use source::{has_catalog_target, is_catalog_relation, is_catalog_schema, sources_of};

/// Which catalog answer a statement needs.
///
/// postgres.js and the other drivers send a handful of fixed discovery
/// queries. The kind is decided from the parsed statement — its relations and
/// projection — so a comment, a column alias or a string value cannot steer
/// the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogQuery {
    /// `SELECT current_schema()` and its aliases.
    CurrentSchema,
    /// `information_schema.tables`.
    InfoSchemaTables,
    /// `information_schema.columns`.
    InfoSchemaColumns,
    /// `pg_catalog.pg_indexes`.
    PgIndexes,
    /// Collections joined to their public namespace.
    Relations,
    /// The public namespace joined to its owner.
    Namespaces,
    /// SQL sequences, roles, policies and enum labels have no entries here.
    EmptyRegistry,
    /// `table_constraints` joined to `constraint_column_usage`.
    ForeignKeys,
    /// `pg_attribute` joined to `pg_index`: a table's primary key.
    PkColumns,
    /// `pg_catalog.pg_type`.
    PgTypes,
    /// postgres.js's array bootstrap: a self-join of `pg_type` over the array
    /// categories, grouped and ordered.
    PgTypeArrayTypes,
}

/// The type of a catalog column, which decides how a literal compares and how
/// an ordering sorts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Text,
    Int,
    Bool,
}

/// One value of a catalog row.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cell {
    Text(String),
    Int(i64),
    Bool(bool),
}

impl Cell {
    pub fn text(&self) -> String {
        match self {
            Cell::Text(value) => value.clone(),
            Cell::Int(value) => value.to_string(),
            Cell::Bool(value) => value.to_string(),
        }
    }
}

/// A projected column: the name the statement gives it, the row slot it reads,
/// and the type the slot is declared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub output: String,
    pub slot: String,
    pub kind: CellKind,
}

/// A catalog statement lowered to what this surface can execute: the kind, the
/// projected columns bound to typed row slots, the `column = literal`
/// conjuncts, an ordering and a row window. Anything the plan cannot express is
/// refused, never ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogPlan {
    pub kind: CatalogQuery,
    /// Bound output columns, in statement order.
    pub projection: Vec<Output>,
    /// `column = literal` conjuncts, bound to slots and typed.
    pub equalities: Vec<(String, Cell)>,
    /// Ordered slot and direction (`true` is descending).
    pub ordering: Vec<(String, bool)>,
    /// `NULLS FIRST`/`LAST` per ordering key, which is the statement's.
    pub placement: Vec<Option<bool>>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    /// The table a `::regclass` literal names, when the statement compares one.
    pub regclass: Option<String>,
}

fn value_at<'row>(row: &'row [(String, Cell)], slot: &str) -> Option<&'row Cell> {
    row.iter()
        .find(|(key, _)| key == slot)
        .map(|(_, cell)| cell)
}

impl CatalogPlan {
    /// Apply the plan's filter, ordering and window to rows keyed by slot.
    ///
    /// Comparison is on the typed slots, before text encoding, so a numeric
    /// ordering is numeric and an integer literal compares as an integer.
    pub fn apply(&self, rows: Vec<Vec<(String, Cell)>>) -> Vec<Vec<(String, Cell)>> {
        let mut rows: Vec<Vec<(String, Cell)>> = rows
            .into_iter()
            .filter(|row| {
                self.equalities.iter().all(|(slot, wanted)| {
                    row.iter()
                        .any(|(name, value)| name == slot && value == wanted)
                })
            })
            .collect();
        if !self.ordering.is_empty() {
            rows.sort_by(|left, right| {
                for (index, (slot, descending)) in self.ordering.iter().enumerate() {
                    let nulls_first = self.placement[index].unwrap_or(*descending);
                    let order = match (value_at(left, slot), value_at(right, slot)) {
                        (Some(l), Some(r)) if *descending => r.cmp(l),
                        (Some(l), Some(r)) => l.cmp(r),
                        (None, None) => std::cmp::Ordering::Equal,
                        (None, Some(_)) if nulls_first => std::cmp::Ordering::Less,
                        (Some(_), None) if !nulls_first => std::cmp::Ordering::Less,
                        _ => std::cmp::Ordering::Greater,
                    };
                    if order.is_ne() {
                        return order;
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        let rows = rows.into_iter().skip(self.offset.unwrap_or(0));
        match self.limit {
            Some(limit) => rows.take(limit).collect(),
            None => rows.collect(),
        }
    }

    /// The columns a response describes, which is the plan's projection — the
    /// same with rows and without.
    pub fn schema(&self) -> Vec<(String, CellKind)> {
        self.projection
            .iter()
            .map(|output| (output.output.clone(), output.kind))
            .collect()
    }

    /// The table this statement asks a `::regclass` literal about.
    pub fn table(&self) -> Option<&str> {
        self.regclass.as_deref()
    }
}

/// How a statement that names a virtual catalog is answered.
#[derive(Debug, PartialEq, Eq)]
pub enum CatalogStatement {
    /// A plan this surface executes exactly.
    Planned(Box<CatalogPlan>),
    /// Catalog SQL whose operation no plan here represents. It is refused, not
    /// run as ordinary SQL: the relation does not exist to read.
    Unsupported,
    /// Ordinary SQL.
    Ordinary,
}

/// Lower `sql` to a plan this surface executes, with every value bound. A
/// parameter placeholder is not a value, so a prepared statement's text has no
/// plan until its values are substituted.
#[cfg(test)]
pub fn catalog_plan(sql: &str) -> Option<CatalogPlan> {
    match catalog_statement(sql, false) {
        CatalogStatement::Planned(plan) => Some(*plan),
        CatalogStatement::Unsupported | CatalogStatement::Ordinary => None,
    }
}

/// Lower `sql` to the plan its shape describes, with a parameter placeholder
/// standing for the value it will be bound to. Use this to describe a
/// statement; Execute checks bound values.
pub fn catalog_shape(sql: &str) -> Option<CatalogPlan> {
    match catalog_statement(sql, true) {
        CatalogStatement::Planned(plan) => Some(*plan),
        CatalogStatement::Unsupported | CatalogStatement::Ordinary => None,
    }
}

// sqlparser 0.55 accepts TABLE only in query bodies, drops the identifier's
// quote style, and consumes two extra tokens for an unqualified name. Expand
// the shorthand at statement, subquery, post-CTE and set operand starts for
// routing only. A TABLE read must never become an executable SELECT plan.
fn parse_catalog_sql(sql: &str) -> Result<(Vec<Statement>, bool), ParserError> {
    let dialect = PostgreSqlDialect {};
    let mut tokens = Tokenizer::new(&dialect, sql).tokenize_with_location()?;
    let mut bodies = Vec::new();
    let mut body_start = true;
    let mut table = None;
    let mut cte_parens = Vec::new();
    let mut opens_cte = false;
    for (index, token) in tokens.iter_mut().enumerate() {
        match &mut token.token {
            Token::Whitespace(_) => continue,
            Token::Word(word) => {
                if let Some((position, starts_body)) = table {
                    if starts_body {
                        bodies.push(position);
                    } else if word.quote_style.is_none() {
                        // Fold an unexpanded TABLE name before the parser
                        // discards the quotes.
                        word.value.make_ascii_lowercase();
                    }
                }
                table = (word.keyword == Keyword::TABLE).then_some((index, body_start));
                opens_cte = matches!(word.keyword, Keyword::AS | Keyword::MATERIALIZED);
                body_start = match word.keyword {
                    Keyword::UNION | Keyword::INTERSECT | Keyword::EXCEPT => true,
                    Keyword::ALL | Keyword::DISTINCT => body_start,
                    _ => false,
                };
            }
            other => {
                table = None;
                body_start = match other {
                    Token::SemiColon => true,
                    Token::LParen => {
                        // Track the end of a CTE, including materialized forms.
                        // After an ordinary expression TABLE may be an alias.
                        if opens_cte || !cte_parens.is_empty() {
                            cte_parens.push(opens_cte);
                        }
                        true
                    }
                    Token::RParen => cte_parens.pop().unwrap_or(false),
                    _ => false,
                };
                opens_cte = false;
            }
        }
    }
    let expanded = !bodies.is_empty();
    if expanded {
        let mut output = Vec::with_capacity(tokens.len() + 2 * bodies.len());
        let mut input = tokens.into_iter();
        let mut start = 0;
        for position in bodies {
            output.extend(input.by_ref().take(position - start));
            let span = input.next().unwrap().span;
            output.push(TokenWithSpan::new(Token::make_keyword("SELECT"), span));
            output.push(TokenWithSpan::new(Token::Mul, span));
            output.push(TokenWithSpan::new(Token::make_keyword("FROM"), span));
            start = position + 1;
        }
        output.extend(input);
        tokens = output;
    }
    let statements = Parser::new(&dialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()?;
    Ok((statements, expanded))
}

/// Classify and bind `sql` in one pass.
pub fn catalog_statement(sql: &str, shape_only: bool) -> CatalogStatement {
    let (statements, expanded_table) = match parse_catalog_sql(sql) {
        Ok(parsed) => parsed,
        Err(_) => return CatalogStatement::Ordinary,
    };
    let [statement] = statements.as_slice() else {
        // A batch is executed in order; a catalog write anywhere in it is not
        // ordinary SQL, so the batch is refused rather than routed as one.
        return if statements
            .iter()
            .any(|s| StatementFacts::of(s).names_catalog)
        {
            CatalogStatement::Unsupported
        } else {
            CatalogStatement::Ordinary
        };
    };
    let facts = StatementFacts::of(statement);
    if !facts.names_catalog {
        return CatalogStatement::Ordinary;
    }
    let Statement::Query(query) = statement else {
        return CatalogStatement::Unsupported;
    };
    let mut body = query.as_ref();
    while let SetExpr::Query(inner) = body.body.as_ref() {
        body = inner;
    }
    let SetExpr::Select(select) = body.body.as_ref() else {
        return CatalogStatement::Unsupported;
    };
    if facts.has_with || expanded_table {
        return CatalogStatement::Unsupported;
    }
    match lower(query, select, shape_only) {
        Some(plan) => CatalogStatement::Planned(Box::new(plan)),
        None => CatalogStatement::Unsupported,
    }
}

#[derive(Default)]
struct StatementFacts {
    names_catalog: bool,
    has_with: bool,
}

impl StatementFacts {
    fn of(statement: &Statement) -> Self {
        let mut facts = Self::default();
        let _ = statement.visit(&mut facts);
        facts
    }
}

impl Visitor for StatementFacts {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        use sqlparser::ast::ObjectType;
        if let Statement::Drop {
            object_type, names, ..
        } = statement
        {
            self.names_catalog |= match object_type {
                ObjectType::Schema => names
                    .iter()
                    .any(|name| name.0.last().is_some_and(is_catalog_schema)),
                ObjectType::Role | ObjectType::Database => false,
                _ => names.iter().any(is_catalog_relation),
            };
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        self.has_with |= query.with.is_some();
        self.names_catalog |= has_catalog_target(&query.body);
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        self.names_catalog |= is_current_schema(expr);
        ControlFlow::Continue(())
    }

    fn pre_visit_relation(&mut self, name: &sqlparser::ast::ObjectName) -> ControlFlow<()> {
        self.names_catalog |= is_catalog_relation(name);
        ControlFlow::Continue(())
    }
}

// Recognize the built-in wherever it appears. Only scalar_plan admits a call.
fn is_current_schema(expr: &Expr) -> bool {
    match expr {
        Expr::Identifier(name) => {
            name.quote_style.is_none() && name.value.eq_ignore_ascii_case("current_schema")
        }
        Expr::Function(function) => {
            let matches = |part: &sqlparser::ast::ObjectNamePart, expected: &str| {
                part.as_ident().is_some_and(|id| match id.quote_style {
                    Some(_) => id.value == expected,
                    None => id.value.eq_ignore_ascii_case(expected),
                })
            };
            match function.name.0.as_slice() {
                [name] => matches(name, "current_schema"),
                [schema, name] => matches(schema, "pg_catalog") && matches(name, "current_schema"),
                _ => false,
            }
        }
        _ => false,
    }
}

fn scalar_plan(query: &Query, select: &Select, shape_only: bool) -> Option<CatalogPlan> {
    if query.order_by.is_some() || select.selection.is_some() {
        return None;
    }
    let [item] = select.projection.as_slice() else {
        return None;
    };
    let (expr, output) = match item {
        SelectItem::ExprWithAlias { expr, alias } => (expr, resolved_ident(alias)),
        SelectItem::UnnamedExpr(expr) => (expr, "current_schema".to_string()),
        _ => return None,
    };
    let expr = peel_nested(expr);
    if !is_current_schema(expr) {
        return None;
    }
    if let Expr::Function(call) = expr {
        if call.uses_odbc_syntax
            || !matches!(call.parameters, FunctionArguments::None)
            || call.filter.is_some()
            || call.over.is_some()
            || !call.within_group.is_empty()
            || call.null_treatment.is_some()
            || match &call.args {
                FunctionArguments::None => false,
                FunctionArguments::List(args) => {
                    !args.args.is_empty()
                        || !args.clauses.is_empty()
                        || args.duplicate_treatment.is_some()
                }
                FunctionArguments::Subquery(_) => true,
            }
        {
            return None;
        }
    }
    let (limit, offset) = row_window(query, shape_only)?;
    Some(CatalogPlan {
        kind: CatalogQuery::CurrentSchema,
        projection: vec![Output {
            output,
            slot: "current_schema".to_string(),
            kind: CellKind::Text,
        }],
        equalities: Vec::new(),
        ordering: Vec::new(),
        placement: Vec::new(),
        limit,
        offset,
        regclass: None,
    })
}

/// The identifier a statement resolves a name to: folded when written
/// unquoted, verbatim when quoted.
fn resolved_ident(ident: &sqlparser::ast::Ident) -> String {
    match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    }
}

fn lower(query: &Query, select: &Select, shape_only: bool) -> Option<CatalogPlan> {
    // Only the outer window belongs to this plan. Inspect every wrapper,
    // including parentheses around WITH or a locking SELECT.
    let mut nested = query;
    loop {
        if !nested.locks.is_empty()
            || nested.fetch.is_some()
            || !nested.limit_by.is_empty()
            || nested.for_clause.is_some()
            || nested.settings.is_some()
            || nested.format_clause.is_some()
        {
            return None;
        }
        let SetExpr::Query(inner) = nested.body.as_ref() else {
            break;
        };
        if inner.limit.is_some() || inner.offset.is_some() || inner.order_by.is_some() {
            return None;
        }
        nested = inner;
    }
    if select.distinct.is_some()
        || select.top.is_some()
        || select.having.is_some()
        || select.qualify.is_some()
        || select.into.is_some()
        || !select.named_window.is_empty()
    {
        return None;
    }
    // postgres.js's array bootstrap groups and self-joins `pg_type`; its
    // grouping is the statement's own, so it is lowered as its own plan
    // rather than admitted as a general grouping exception.
    if let Some(plan) = array_types_plan(query, select, shape_only) {
        return Some(plan);
    }
    if !matches!(
        select.group_by,
        sqlparser::ast::GroupByExpr::Expressions(ref expressions, ref modifiers)
            if expressions.is_empty() && modifiers.is_empty()
    ) {
        return None;
    }
    if select.from.is_empty() {
        return scalar_plan(query, select, shape_only);
    }
    let (kind, sources) = sources_of(select)?;
    let projection = projection_of(kind, select, &sources)?;
    let (equalities, regclass, excludes_all) = equalities_of(kind, select, &sources, shape_only)?;
    let (ordering, placement) = ordering_of(kind, query, &sources, &projection)?;
    let (limit, offset) = row_window(query, shape_only)?;
    Some(CatalogPlan {
        kind,
        projection,
        equalities,
        ordering,
        placement,
        limit: if excludes_all { Some(0) } else { limit },
        offset,
        regclass,
    })
}

#[cfg(test)]
pub fn catalog_query(sql: &str) -> Option<CatalogQuery> {
    catalog_plan(sql).map(|plan| plan.kind)
}

/// Whether `sql` is answered by the catalog handler: a plan, or catalog SQL
/// this surface refuses.
pub fn is_system_catalog_query(sql: &str) -> bool {
    // A prepared statement's text carries placeholders instead of values; it is
    // still this surface's, and describing it must not fall through to the SQL
    // translator.
    matches!(
        catalog_statement(sql, true),
        CatalogStatement::Planned(_) | CatalogStatement::Unsupported
    )
}

/// Classify `sql` exactly as Execute will: with its values bound.
pub fn catalog_classification(sql: &str) -> CatalogStatement {
    catalog_statement(sql, false)
}
