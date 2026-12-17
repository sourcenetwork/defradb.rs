use sqlparser::ast::{
    BinaryOperator, Expr, GroupByExpr, Ident, JoinOperator, ObjectName, OrderBy, OrderByKind,
    Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor,
    UnaryOperator, Value,
};

use super::first_statement;
use crate::error::PgCompatError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogQuery {
    pub shape: CatalogShape,
    pub fields: Vec<CatalogField>,
    pub columns: Vec<CatalogOutput>,
    pub filter: Option<CatalogFilter>,
    pub order: Vec<CatalogOrder>,
    pub limit: Option<usize>,
    pub offset: usize,
    pub unresolved_params: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CatalogShape {
    CurrentSchema,
    InformationSchemaTables { source: String },
    InformationSchemaColumns { source: String },
    PgIndexes { source: String },
    PgTypes { source: String },
    ForeignKeys { constraints: String, usage: String },
    PrimaryKeys { attribute: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogField {
    pub source: String,
    pub column: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogOutput {
    pub field: usize,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogOrder {
    pub field: usize,
    pub ascending: bool,
    pub nulls_first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CatalogFilter {
    Predicate(CatalogPredicate),
    And(Vec<CatalogFilter>),
    Or(Vec<CatalogFilter>),
    Not(Box<CatalogFilter>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogPredicate {
    pub field: usize,
    pub operator: CatalogOperator,
    pub value: Option<CatalogValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogOperator {
    Eq,
    Ne,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CatalogValue {
    Text(String),
    Placeholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableClass {
    InformationSchemaTables,
    InformationSchemaColumns,
    TableConstraints,
    ConstraintColumnUsage,
    PgType,
    PgIndexes,
    PgIndex,
    PgAttribute,
    OtherCatalog,
}

struct Occurrence {
    class: TableClass,
    alias: String,
}

/// Whether `sql` is a catalog query, including one with a shape we refuse.
///
/// Parsing is what separates a catalog reference from the same spelling in a
/// comment, a cast, or a user table such as `pg_events`.
pub fn is_system_catalog_query(sql: &str) -> bool {
    match catalog_query(sql) {
        Ok(None) => false,
        Ok(Some(_)) | Err(_) => true,
    }
}

pub(crate) fn catalog_query(sql: &str) -> Result<Option<CatalogQuery>, PgCompatError> {
    let Some(Statement::Query(query)) = first_statement(sql) else {
        return Ok(None);
    };
    if !query_references_catalog(&query) {
        return Ok(None);
    }
    parse_catalog_query(&query).map(Some)
}

fn query_references_catalog(query: &Query) -> bool {
    set_expr_references_catalog(query.body.as_ref())
}

fn set_expr_references_catalog(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select_references_catalog(select),
        SetExpr::SetOperation { left, right, .. } => {
            set_expr_references_catalog(left) || set_expr_references_catalog(right)
        }
        SetExpr::Query(query) => query_references_catalog(query),
        _ => false,
    }
}

fn select_references_catalog(select: &Select) -> bool {
    if select.from.is_empty() {
        return select.projection.iter().any(|item| match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                is_current_schema(expr)
            }
            _ => false,
        });
    }
    select.from.iter().any(|from| {
        relation_references_catalog(&from.relation)
            || from
                .joins
                .iter()
                .any(|join| relation_references_catalog(&join.relation))
    })
}

fn relation_references_catalog(relation: &TableFactor) -> bool {
    match relation {
        TableFactor::Table { name, .. } => table_class(name).is_some(),
        TableFactor::Derived { subquery, .. } => query_references_catalog(subquery),
        _ => false,
    }
}

fn is_current_schema(expr: &Expr) -> bool {
    match expr {
        Expr::Function(function) => function
            .name
            .to_string()
            .eq_ignore_ascii_case("current_schema"),
        Expr::Nested(expr) => is_current_schema(expr),
        _ => false,
    }
}

fn table_class(name: &ObjectName) -> Option<TableClass> {
    let parts: Vec<String> = name.0.iter().filter_map(ident_part).collect();
    let table = parts.last()?;
    if let Some(schema) = parts.iter().rev().nth(1) {
        return match schema.as_str() {
            "information_schema" => Some(match table.as_str() {
                "tables" => TableClass::InformationSchemaTables,
                "columns" => TableClass::InformationSchemaColumns,
                "table_constraints" => TableClass::TableConstraints,
                "constraint_column_usage" => TableClass::ConstraintColumnUsage,
                _ => TableClass::OtherCatalog,
            }),
            "pg_catalog" => Some(pg_table_class(table)),
            _ => None,
        };
    }
    is_known_pg_table(table).then(|| pg_table_class(table))
}

fn is_known_pg_table(table: &str) -> bool {
    matches!(
        table,
        "pg_type"
            | "pg_indexes"
            | "pg_index"
            | "pg_attribute"
            | "pg_enum"
            | "pg_class"
            | "pg_namespace"
            | "pg_constraint"
            | "pg_attrdef"
    )
}

fn pg_table_class(table: &str) -> TableClass {
    match table {
        "pg_type" => TableClass::PgType,
        "pg_indexes" => TableClass::PgIndexes,
        "pg_index" => TableClass::PgIndex,
        "pg_attribute" => TableClass::PgAttribute,
        _ => TableClass::OtherCatalog,
    }
}

fn ident_part(part: &sqlparser::ast::ObjectNamePart) -> Option<String> {
    part.as_ident().map(ident_name)
}

fn ident_name(ident: &Ident) -> String {
    if ident.quote_style.is_none() {
        ident.value.to_ascii_lowercase()
    } else {
        ident.value.clone()
    }
}

fn parse_catalog_query(query: &Query) -> Result<CatalogQuery, PgCompatError> {
    let select = match query.body.as_ref() {
        SetExpr::Select(select) => select,
        SetExpr::Query(inner) => return parse_catalog_query(inner),
        _ => return unsupported("catalog set operations are not supported"),
    };
    if select.from.is_empty() {
        return parse_current_schema(query, select);
    }
    let (shape, fields) = parse_shape(select)?;
    let allow_group = matches!(shape, CatalogShape::PrimaryKeys { .. });
    reject_unsupported_clauses(query, select, allow_group)?;
    let columns = parse_projection(select, &fields)?;
    let mut unresolved_params = false;
    let filter = if allow_group {
        None
    } else {
        select
            .selection
            .as_ref()
            .map(|expr| parse_filter(expr, &fields, &mut unresolved_params))
            .transpose()?
    };
    let order = parse_order(query.order_by.as_ref(), &fields, &columns)?;
    let limit = query
        .limit
        .as_ref()
        .map(|expr| parse_count(expr, &mut unresolved_params))
        .transpose()?
        .flatten();
    let offset = query
        .offset
        .as_ref()
        .map(|offset| parse_count(&offset.value, &mut unresolved_params))
        .transpose()?
        .flatten()
        .unwrap_or(0);
    Ok(CatalogQuery {
        shape,
        fields,
        columns,
        filter,
        order,
        limit,
        offset,
        unresolved_params,
    })
}

fn parse_current_schema(query: &Query, select: &Select) -> Result<CatalogQuery, PgCompatError> {
    reject_unsupported_clauses(query, select, false)?;
    if select.selection.is_some() || query.order_by.is_some() || query.limit.is_some() {
        return unsupported("current_schema() does not support filtering, ordering or paging");
    }
    let [item] = select.projection.as_slice() else {
        return unsupported("current_schema() must be the only selected expression");
    };
    let (expr, alias) = match item {
        SelectItem::UnnamedExpr(expr) => (expr, None),
        SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias)),
        _ => return unsupported("current_schema() must be selected as a function"),
    };
    if !is_current_schema(expr) {
        return unsupported("catalog SELECT without FROM must project current_schema()");
    }
    let name = alias
        .map(ident_name)
        .unwrap_or_else(|| "current_schema".into());
    Ok(CatalogQuery {
        shape: CatalogShape::CurrentSchema,
        fields: vec![CatalogField {
            source: String::new(),
            column: "current_schema".into(),
        }],
        columns: vec![CatalogOutput { field: 0, name }],
        filter: None,
        order: Vec::new(),
        limit: None,
        offset: 0,
        unresolved_params: false,
    })
}

fn parse_shape(select: &Select) -> Result<(CatalogShape, Vec<CatalogField>), PgCompatError> {
    let [from] = select.from.as_slice() else {
        return unsupported("catalog queries support only one FROM table");
    };
    let first = parse_occurrence(&from.relation)?;
    let mut occurrences = vec![first];
    for join in &from.joins {
        if !matches!(join.join_operator, JoinOperator::Inner(_)) {
            return unsupported("catalog joins must be inner joins");
        }
        occurrences.push(parse_occurrence(&join.relation)?);
    }
    let shape = match occurrences.as_slice() {
        [one] => match one.class {
            TableClass::InformationSchemaTables => CatalogShape::InformationSchemaTables {
                source: one.alias.clone(),
            },
            TableClass::InformationSchemaColumns => CatalogShape::InformationSchemaColumns {
                source: one.alias.clone(),
            },
            TableClass::PgIndexes => CatalogShape::PgIndexes {
                source: one.alias.clone(),
            },
            TableClass::PgType => CatalogShape::PgTypes {
                source: one.alias.clone(),
            },
            _ => return unsupported("unsupported PostgreSQL catalog table or query shape"),
        },
        [left, right]
            if matches!(left.class, TableClass::TableConstraints)
                && matches!(right.class, TableClass::ConstraintColumnUsage) =>
        {
            CatalogShape::ForeignKeys {
                constraints: left.alias.clone(),
                usage: right.alias.clone(),
            }
        }
        [left, right]
            if matches!(left.class, TableClass::ConstraintColumnUsage)
                && matches!(right.class, TableClass::TableConstraints) =>
        {
            CatalogShape::ForeignKeys {
                constraints: right.alias.clone(),
                usage: left.alias.clone(),
            }
        }
        [index, attribute]
            if matches!(index.class, TableClass::PgIndex)
                && matches!(attribute.class, TableClass::PgAttribute) =>
        {
            CatalogShape::PrimaryKeys {
                attribute: attribute.alias.clone(),
            }
        }
        [attribute, index]
            if matches!(attribute.class, TableClass::PgAttribute)
                && matches!(index.class, TableClass::PgIndex) =>
        {
            CatalogShape::PrimaryKeys {
                attribute: attribute.alias.clone(),
            }
        }
        _ => return unsupported("unsupported PostgreSQL catalog table or join shape"),
    };
    let fields = catalog_fields(&shape);
    Ok((shape, fields))
}

fn parse_occurrence(relation: &TableFactor) -> Result<Occurrence, PgCompatError> {
    let TableFactor::Table { name, alias, .. } = relation else {
        return unsupported("catalog queries require simple table references");
    };
    let class = table_class(name)
        .ok_or_else(|| PgCompatError::UnsupportedSql("catalog query mixes a user table".into()))?;
    let table = name.0.last().and_then(ident_part).unwrap_or_default();
    let alias = alias
        .as_ref()
        .map(|alias| ident_name(&alias.name))
        .unwrap_or(table);
    Ok(Occurrence { class, alias })
}

fn catalog_fields(shape: &CatalogShape) -> Vec<CatalogField> {
    let source = |alias: &str, columns: &[&str]| -> Vec<CatalogField> {
        columns
            .iter()
            .map(|column| CatalogField {
                source: alias.to_string(),
                column: (*column).to_string(),
            })
            .collect()
    };
    match shape {
        CatalogShape::CurrentSchema => Vec::new(),
        CatalogShape::InformationSchemaTables { source: alias } => {
            source(alias, &["table_schema", "table_name", "table_type"])
        }
        CatalogShape::InformationSchemaColumns { source: alias } => source(
            alias,
            &[
                "table_schema",
                "table_name",
                "column_name",
                "ordinal_position",
                "data_type",
                "is_nullable",
            ],
        ),
        CatalogShape::PgIndexes { source: alias } => {
            source(alias, &["schemaname", "tablename", "indexname"])
        }
        CatalogShape::PgTypes { source: alias } => source(alias, &["oid", "typname"]),
        CatalogShape::ForeignKeys { constraints, usage } => {
            let mut fields = source(
                constraints,
                &[
                    "table_name",
                    "constraint_name",
                    "constraint_type",
                    "table_schema",
                ],
            );
            fields.extend(source(
                usage,
                &["table_name", "constraint_name", "table_schema"],
            ));
            fields
        }
        CatalogShape::PrimaryKeys { attribute } => source(attribute, &["attname"]),
    }
}

fn reject_unsupported_clauses(
    query: &Query,
    select: &Select,
    allow_group: bool,
) -> Result<(), PgCompatError> {
    let unsupported_query = query.with.is_some()
        || !query.limit_by.is_empty()
        || query.fetch.is_some()
        || !query.locks.is_empty()
        || query.for_clause.is_some()
        || query.settings.is_some()
        || query.format_clause.is_some();
    let unsupported_select = select.distinct.is_some()
        || select.top.is_some()
        || select.into.is_some()
        || !select.lateral_views.is_empty()
        || select.prewhere.is_some()
        || !select.cluster_by.is_empty()
        || !select.distribute_by.is_empty()
        || !select.sort_by.is_empty()
        || !select.named_window.is_empty()
        || select.qualify.is_some()
        || select.value_table_mode.is_some()
        || select.connect_by.is_some();
    if unsupported_query || unsupported_select {
        return unsupported("unsupported clause in PostgreSQL catalog query");
    }
    let grouped = match &select.group_by {
        GroupByExpr::All(_) => true,
        GroupByExpr::Expressions(exprs, _) => !exprs.is_empty(),
    };
    if !allow_group && (grouped || select.having.is_some()) {
        return unsupported("grouping or HAVING in PostgreSQL catalog queries is not supported");
    }
    Ok(())
}

fn parse_projection(
    select: &Select,
    fields: &[CatalogField],
) -> Result<Vec<CatalogOutput>, PgCompatError> {
    let mut columns = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr) => {
                let (field, name) = resolve_expr(expr, fields)?;
                columns.push(CatalogOutput { field, name });
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let (field, _) = resolve_expr(expr, fields)?;
                columns.push(CatalogOutput {
                    field,
                    name: ident_name(alias),
                });
            }
            SelectItem::Wildcard(_) => {
                if fields.is_empty() {
                    return unsupported("catalog wildcard has no supported columns");
                }
                for (field, column) in fields.iter().enumerate() {
                    columns.push(CatalogOutput {
                        field,
                        name: column.column.clone(),
                    });
                }
            }
            SelectItem::QualifiedWildcard(kind, _) => {
                let SelectItemQualifiedWildcardKind::ObjectName(name) = kind else {
                    return unsupported("unsupported qualified wildcard in catalog query");
                };
                let alias = name.0.last().and_then(ident_part).unwrap_or_default();
                let before = columns.len();
                for (field, column) in fields.iter().enumerate() {
                    if column.source == alias {
                        columns.push(CatalogOutput {
                            field,
                            name: column.column.clone(),
                        });
                    }
                }
                if columns.len() == before {
                    return unsupported("catalog qualified wildcard names no supported columns");
                }
            }
        }
    }
    if columns.is_empty() {
        return unsupported("catalog query selects no columns");
    }
    Ok(columns)
}

fn resolve_expr(expr: &Expr, fields: &[CatalogField]) -> Result<(usize, String), PgCompatError> {
    match expr {
        Expr::Identifier(ident) => {
            let name = ident_name(ident);
            let field = resolve_column(fields, None, &name)?;
            Ok((field, name))
        }
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
            let name = ident_name(parts.last().unwrap());
            let source = ident_name(&parts[parts.len() - 2]);
            let field = resolve_column(fields, Some(&source), &name)?;
            Ok((field, name))
        }
        _ => unsupported("unsupported SELECT expression in catalog query"),
    }
}

fn resolve_column(
    fields: &[CatalogField],
    source: Option<&str>,
    column: &str,
) -> Result<usize, PgCompatError> {
    if let Some(source) = source {
        return fields
            .iter()
            .position(|field| field.source == source && field.column == column)
            .ok_or_else(|| {
                PgCompatError::UnsupportedSql(format!(
                    "catalog column `{source}.{column}` is not supported"
                ))
            });
    }
    let mut matches = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.column == column);
    let Some((index, _)) = matches.next() else {
        return unsupported(&format!("catalog column `{column}` is not supported"));
    };
    if matches.next().is_some() {
        return unsupported(&format!("catalog column `{column}` is ambiguous"));
    }
    Ok(index)
}

fn parse_filter(
    expr: &Expr,
    fields: &[CatalogField],
    unresolved_params: &mut bool,
) -> Result<CatalogFilter, PgCompatError> {
    match expr {
        Expr::Nested(inner) => parse_filter(inner, fields, unresolved_params),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And => Ok(CatalogFilter::And(vec![
                parse_filter(left, fields, unresolved_params)?,
                parse_filter(right, fields, unresolved_params)?,
            ])),
            BinaryOperator::Or => Ok(CatalogFilter::Or(vec![
                parse_filter(left, fields, unresolved_params)?,
                parse_filter(right, fields, unresolved_params)?,
            ])),
            BinaryOperator::Eq | BinaryOperator::NotEq => {
                let operator = if *op == BinaryOperator::Eq {
                    CatalogOperator::Eq
                } else {
                    CatalogOperator::Ne
                };
                if let Ok(field) = resolve_expr(left, fields) {
                    return Ok(CatalogFilter::Predicate(CatalogPredicate {
                        field: field.0,
                        operator,
                        value: Some(parse_literal(right, unresolved_params)?),
                    }));
                }
                let (field, _) = resolve_expr(right, fields)?;
                Ok(CatalogFilter::Predicate(CatalogPredicate {
                    field,
                    operator,
                    value: Some(parse_literal(left, unresolved_params)?),
                }))
            }
            _ => unsupported("unsupported operator in PostgreSQL catalog filter"),
        },
        Expr::IsNull(inner) => Ok(CatalogFilter::Predicate(CatalogPredicate {
            field: resolve_expr(inner, fields)?.0,
            operator: CatalogOperator::IsNull,
            value: None,
        })),
        Expr::IsNotNull(inner) => Ok(CatalogFilter::Predicate(CatalogPredicate {
            field: resolve_expr(inner, fields)?.0,
            operator: CatalogOperator::IsNotNull,
            value: None,
        })),
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => Ok(CatalogFilter::Not(Box::new(parse_filter(
            expr,
            fields,
            unresolved_params,
        )?))),
        _ => unsupported("unsupported expression in PostgreSQL catalog filter"),
    }
}

fn parse_literal(expr: &Expr, unresolved_params: &mut bool) -> Result<CatalogValue, PgCompatError> {
    let Expr::Value(value) = expr else {
        return unsupported("catalog filters compare columns with literals");
    };
    match &value.value {
        Value::SingleQuotedString(text) | Value::DoubleQuotedString(text) => {
            Ok(CatalogValue::Text(text.clone()))
        }
        Value::Number(number, _) => Ok(CatalogValue::Text(number.clone())),
        Value::Boolean(boolean) => Ok(CatalogValue::Text(boolean.to_string())),
        Value::Placeholder(_) => {
            *unresolved_params = true;
            Ok(CatalogValue::Placeholder)
        }
        _ => unsupported("unsupported literal in PostgreSQL catalog filter"),
    }
}

fn parse_order(
    order_by: Option<&OrderBy>,
    fields: &[CatalogField],
    columns: &[CatalogOutput],
) -> Result<Vec<CatalogOrder>, PgCompatError> {
    let Some(order_by) = order_by else {
        return Ok(Vec::new());
    };
    let OrderByKind::Expressions(exprs) = &order_by.kind else {
        return unsupported("unsupported ORDER BY in PostgreSQL catalog query");
    };
    let mut order = Vec::with_capacity(exprs.len());
    for expr in exprs {
        if expr.with_fill.is_some() {
            return unsupported("ORDER BY WITH FILL is not supported in catalog queries");
        }
        let field = match &expr.expr {
            Expr::Identifier(ident) if resolve_expr(&expr.expr, fields).is_err() => {
                let name = ident_name(ident);
                let mut matches = columns.iter().filter(|column| column.name == name);
                let Some(column) = matches.next() else {
                    return unsupported(&format!("catalog ORDER BY `{name}` is not supported"));
                };
                if matches.next().is_some() {
                    return unsupported(&format!("catalog ORDER BY `{name}` is ambiguous"));
                }
                column.field
            }
            _ => resolve_expr(&expr.expr, fields)?.0,
        };
        let ascending = expr.options.asc.unwrap_or(true);
        let nulls_first = expr.options.nulls_first.unwrap_or(!ascending);
        order.push(CatalogOrder {
            field,
            ascending,
            nulls_first,
        });
    }
    Ok(order)
}

fn parse_count(expr: &Expr, unresolved_params: &mut bool) -> Result<Option<usize>, PgCompatError> {
    let Expr::Value(value) = expr else {
        return unsupported("catalog LIMIT and OFFSET require a numeric literal");
    };
    match &value.value {
        Value::Number(number, _) => number
            .parse()
            .map(Some)
            .map_err(|_| PgCompatError::UnsupportedSql("invalid catalog LIMIT or OFFSET".into())),
        Value::Placeholder(_) => {
            *unresolved_params = true;
            Ok(None)
        }
        _ => unsupported("catalog LIMIT and OFFSET require a numeric literal"),
    }
}

fn unsupported<T>(message: &str) -> Result<T, PgCompatError> {
    Err(PgCompatError::UnsupportedSql(message.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.catalog")]
    fn comments_and_user_tables_do_not_route_to_catalog() {
        assert!(catalog_query(
            "SELECT bucket FROM pg_events /* pg_catalog */ GROUP BY bucket HAVING COUNT(*) > 0"
        )
        .unwrap()
        .is_none());
        assert!(catalog_query("SELECT name FROM public.pg_indexes")
            .unwrap()
            .is_none());
        assert!(
            catalog_query("SELECT event FROM pg_events WHERE kind::pg_catalog.text = 'x'")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.catalog")]
    fn a_catalog_projection_keeps_its_column_and_alias() {
        let query = catalog_query(
            "SELECT table_name AS name FROM information_schema.tables \
             WHERE table_schema = 'public' ORDER BY name LIMIT 1",
        )
        .unwrap()
        .unwrap();
        assert_eq!(query.columns.len(), 1);
        assert_eq!(query.columns[0].name, "name");
        assert_eq!(query.fields[query.columns[0].field].column, "table_name");
        assert_eq!(query.order[0].field, query.columns[0].field);
        assert_eq!(query.limit, Some(1));
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.catalog")]
    fn unsupported_catalog_shapes_are_refused() {
        for sql in [
            "SELECT COUNT(*) FROM information_schema.tables",
            "SELECT table_name FROM information_schema.tables GROUP BY table_name",
            "SELECT table_name FROM information_schema.tables ORDER BY 1",
            "SELECT * FROM pg_catalog.pg_class",
            "SELECT table_name FROM information_schema.tables UNION \
             SELECT table_name FROM information_schema.tables",
        ] {
            assert!(catalog_query(sql).is_err(), "{sql}");
            assert!(is_system_catalog_query(sql), "{sql}");
        }
    }
}
