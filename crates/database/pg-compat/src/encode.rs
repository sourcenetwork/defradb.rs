mod projected_cast;

use std::sync::Arc;

use futures::stream;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response, Tag};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use schema::{CollectionVersion, FieldKind};
use serde_json::Value as JsonValue;

use crate::bridge::{expr::SelectColumn, Cell};
use crate::types::field_kind_to_pg_type;

#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    name: &'a str,
    cast: Option<projected_cast::IntegerCast<'a>>,
}

/// Build a PG response from a GraphQL JSON result and collection schema.
///
/// `data` is the JSON array of documents returned by QueryExecutor.
/// `collection` provides field metadata for type-correct encoding.
/// `requested_fields` constrains which columns to include. If it contains "*",
/// all scalar fields from the collection are included.
pub fn encode_response(
    data: &[JsonValue],
    collection: &CollectionVersion,
    requested_fields: &[String],
) -> PgWireResult<Response> {
    let fields = resolve_fields(collection, requested_fields);
    encode_rows(
        data,
        build_field_infos(&fields),
        fields.iter().map(|(name, _)| Source { name, cast: None }),
        false,
    )
}

// Bind the wire name and type together, but retain the source key for reading
// each document. Neither duplicate labels nor repeated sources collapse slots.
pub(crate) fn projection_schema<'source>(
    collection: &'source CollectionVersion,
    columns: &'source [SelectColumn],
    mut keys: Option<&mut Vec<Source<'source>>>,
) -> PgWireResult<Vec<FieldInfo>> {
    let mut fields = Vec::with_capacity(columns.len());
    let mut push = |source: Source<'source>, label: &str, ty| {
        if let Some(keys) = &mut keys {
            keys.push(source);
        }
        fields.push(FieldInfo::new(
            label.to_owned(),
            None,
            None,
            ty,
            FieldFormat::Text,
        ));
    };
    for column in columns {
        if column.source == "*" {
            for field in collection
                .fields
                .iter()
                .filter(|field| field.kind.is_scalar())
            {
                push(
                    Source {
                        name: &field.name,
                        cast: None,
                    },
                    &field.name,
                    field_kind_to_pg_type(&field.kind),
                );
            }
            continue;
        }
        let ty = collection
            .field_by_name(&column.source)
            .map(|field| field_kind_to_pg_type(&field.kind))
            .unwrap_or(Type::TEXT);
        let cast = projected_cast::bind(&ty, &column.casts)?;
        let label = column.alias.as_ref().unwrap_or(&column.source);
        push(
            Source {
                name: &column.source,
                cast,
            },
            label,
            column.casts.last().cloned().unwrap_or(ty),
        );
    }
    Ok(fields)
}

pub(crate) fn encode_projection(
    data: &[JsonValue],
    collection: &CollectionVersion,
    columns: &[SelectColumn],
) -> PgWireResult<Response> {
    let mut keys = Vec::with_capacity(columns.len());
    let fields = projection_schema(collection, columns, Some(&mut keys))?;
    encode_rows(data, fields, keys.iter().copied(), false)
}

pub(crate) fn encode_rows<'source, Keys>(
    data: &[JsonValue],
    fields: Vec<FieldInfo>,
    keys: Keys,
    distinct: bool,
) -> PgWireResult<Response>
where
    Keys: Iterator<Item = Source<'source>> + Clone,
{
    let schema = Arc::new(fields);

    let mut rows = Vec::with_capacity(data.len());
    for doc in data {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for (source, field) in keys.clone().zip(schema.iter()) {
            let value = doc.get(source.name);
            if let (Some(cast), Some(cell)) = (source.cast, value.filter(|v| !v.is_null())) {
                encoder.encode_field(&projected_cast::integer_value(cell, cast)?)?;
            } else {
                encode_value(&mut encoder, value, field.datatype())?;
            }
        }
        rows.push(encoder.take_row());
    }

    // Compare the projected cells, including null and length markers. Two
    // different floats may round to the same integer. Borrow row bytes rather
    // than keeping a second copy of every result.
    if distinct {
        use rapidhash::{HashSetExt, RapidHashSet};
        let mut seen = RapidHashSet::new();
        let keep: Vec<_> = rows.iter().map(|row| seen.insert(&row.data[..])).collect();
        let mut keep = keep.into_iter();
        rows.retain(|_| keep.next().unwrap());
    }

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(rows.into_iter().map(Ok)),
    )))
}

/// Build a response for an empty result set (table not found or no data).
pub fn encode_empty_response(message: &str) -> Response {
    Response::Execution(Tag::new(message))
}

/// Build a SELECT response with zero rows and no columns.
pub fn encode_empty_query_response() -> Response {
    let schema = Arc::new(vec![]);
    Response::Query(QueryResponse::new(schema, stream::iter(vec![])))
}

/// Build a response for a synthetic query (SELECT without FROM).
pub fn encode_synthetic_response(columns: &[(String, String)]) -> PgWireResult<Response> {
    if columns.is_empty() {
        return Ok(encode_empty_query_response());
    }

    let field_infos: Vec<FieldInfo> = columns
        .iter()
        .map(|(name, _)| FieldInfo::new(name.clone(), None, None, Type::TEXT, FieldFormat::Text))
        .collect();
    let schema = Arc::new(field_infos);

    let mut encoder = DataRowEncoder::new(schema.clone());
    for (_name, value) in columns {
        encoder.encode_field(&value.as_str())?;
    }
    let row = encoder.take_row();

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(vec![Ok(row)]),
    )))
}

/// Encode a planned catalog answer: the plan's own schema, over the rows its
/// predicates, ordering and window left.
pub fn encode_planned_rows(
    plan: &crate::bridge::CatalogPlan,
    rows: Vec<Vec<(String, Cell)>>,
) -> PgWireResult<Response> {
    let rows = plan.apply(rows);
    let schema = Arc::new(
        plan.schema()
            .into_iter()
            .map(|(output, _)| text_field(&output))
            .collect::<Vec<_>>(),
    );
    let mut encoded = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for output in &plan.projection {
            let value = row
                .iter()
                .find(|(slot, _)| *slot == output.slot)
                .map(|(_, cell)| cell.text());
            encoder.encode_field(&value)?;
        }
        encoded.push(Ok(encoder.take_row()));
    }
    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(encoded),
    )))
}

/// The fixed `pg_type` rows, before any window or projection.
pub fn pg_type_rows() -> Vec<Vec<(String, Cell)>> {
    pg_types()
        .into_iter()
        .map(|(oid, name)| {
            vec![
                (
                    "pg_type.oid".to_string(),
                    Cell::Int(oid.parse().unwrap_or_default()),
                ),
                ("pg_type.typname".to_string(), Cell::Text(name.to_string())),
            ]
        })
        .collect()
}

/// The array-type bootstrap's rows: each array category's element type and the
/// type of an array of it. The registry is fixed, and only the categories the
/// statement asks for are emitted.
pub fn pg_type_array_rows() -> Vec<Vec<(String, Cell)>> {
    // (element oid, element category, array oid) over the registry above: the
    // scalar types that have an array type, plus `text`.
    let arrays: &[(i32, &str, i32)] = &[
        (16, "A", 1000),   // bool[]
        (20, "A", 1016),   // int8[]
        (21, "A", 1005),   // int2[]
        (23, "A", 1007),   // int4[]
        (25, "A", 1009),   // text[]
        (114, "A", 199),   // json[]
        (700, "A", 1021),  // float4[]
        (701, "A", 1022),  // float8[]
        (1043, "A", 1015), // varchar[]
        (1114, "A", 1115), // timestamp[]
        (1184, "A", 1185), // timestamptz[]
        (3802, "A", 3807), // jsonb[]
    ];
    arrays
        .iter()
        .map(|(element, category, array)| {
            vec![
                ("a.typelem".to_string(), Cell::Int(i64::from(*element))),
                (
                    "a.typcategory".to_string(),
                    Cell::Text((*category).to_string()),
                ),
                ("b.typarray".to_string(), Cell::Int(i64::from(*array))),
                ("b.oid".to_string(), Cell::Int(i64::from(*element))),
            ]
        })
        .collect()
}

fn pg_types() -> Vec<(&'static str, &'static str)> {
    vec![
        ("16", "bool"),
        ("20", "int8"),
        ("21", "int2"),
        ("23", "int4"),
        ("25", "text"),
        ("114", "json"),
        ("700", "float4"),
        ("701", "float8"),
        ("1043", "varchar"),
        ("1114", "timestamp"),
        ("1184", "timestamptz"),
        ("3802", "jsonb"),
    ]
}

/// Return field infos for describe responses on system catalog queries: the
/// same columns the catalog handler answers with, chosen from the parsed
/// statement's kind so a comment or an alias cannot steer it.
pub fn describe_system_catalog(sql: &str) -> Vec<FieldInfo> {
    // A planned statement describes its own projection, which is exactly what
    // its Execute emits, rows or no rows.
    crate::bridge::catalog_shape(sql)
        .map(|plan| catalog_fields(&plan))
        .unwrap_or_default()
}

pub(crate) fn catalog_fields(plan: &crate::bridge::CatalogPlan) -> Vec<FieldInfo> {
    plan.schema()
        .into_iter()
        .map(|(output, _)| text_field(&output))
        .collect()
}

/// Return field infos for describe responses on synthetic queries (SELECT without FROM).
pub fn describe_synthetic_query(sql: &str) -> Vec<FieldInfo> {
    let Ok(Some(stmt)) = crate::bridge::parse_statement(sql) else {
        return vec![];
    };

    if let sqlparser::ast::Statement::Query(query) = stmt {
        if let sqlparser::ast::SetExpr::Select(select) = query.body.as_ref() {
            if select.from.is_empty() {
                return select
                    .projection
                    .iter()
                    .map(|item| match item {
                        sqlparser::ast::SelectItem::ExprWithAlias { alias, .. } => {
                            text_field(&alias.value)
                        }
                        sqlparser::ast::SelectItem::UnnamedExpr(expr) => {
                            text_field(&format!("{}", expr))
                        }
                        _ => text_field("?column?"),
                    })
                    .collect();
            }
        }
    }

    vec![]
}

/// Catalog metadata presents non-scalar fields as text.
pub fn field_kind_to_pg_type_name(kind: &FieldKind) -> String {
    match kind {
        FieldKind::Scalar(_) => pg_type_name(&field_kind_to_pg_type(kind)).to_owned(),
        _ => "text".to_string(),
    }
}

/// Use SQL names rather than internal PostgreSQL names such as `int8`.
pub(crate) fn pg_type_name(ty: &Type) -> &str {
    match *ty {
        Type::BOOL => "boolean",
        Type::INT8 => "bigint",
        Type::FLOAT8 => "double precision",
        Type::FLOAT4 => "real",
        Type::TIMESTAMPTZ => "timestamp with time zone",
        _ => ty.name(),
    }
}

/// Extract column names from a RETURNING clause (INSERT/UPDATE/DELETE).
pub fn extract_returning_columns(sql: &str) -> Vec<String> {
    let Ok(Some(stmt)) = crate::bridge::parse_statement(sql) else {
        return vec![];
    };

    let returning = match &stmt {
        sqlparser::ast::Statement::Insert(insert) => insert.returning.as_ref(),
        sqlparser::ast::Statement::Update { returning, .. } => returning.as_ref(),
        sqlparser::ast::Statement::Delete(delete) => delete.returning.as_ref(),
        _ => return vec![],
    };

    match returning {
        Some(items) => items
            .iter()
            .map(|item| match item {
                sqlparser::ast::SelectItem::ExprWithAlias { alias, .. } => alias.value.clone(),
                sqlparser::ast::SelectItem::UnnamedExpr(expr) => {
                    extract_column_name_from_expr(expr)
                }
                sqlparser::ast::SelectItem::Wildcard(_) => "*".to_string(),
                sqlparser::ast::SelectItem::QualifiedWildcard(name, _) => {
                    format!("{}.*", name)
                }
            })
            .collect(),
        None => vec![],
    }
}

/// Extract output column names from a SELECT statement.
///
/// Handles aliases (`AS name`), qualified columns (`t.col`), and expressions.
/// Falls back to `?column?` for unparseable items.
pub fn extract_select_columns(sql: &str) -> Vec<String> {
    let Ok(Some(stmt)) = crate::bridge::parse_statement(sql) else {
        return vec![];
    };

    if let sqlparser::ast::Statement::Query(query) = stmt {
        return extract_columns_from_set_expr(query.body.as_ref());
    }

    vec![]
}

fn extract_columns_from_set_expr(body: &sqlparser::ast::SetExpr) -> Vec<String> {
    match body {
        sqlparser::ast::SetExpr::Select(select) => select
            .projection
            .iter()
            .map(|item| match item {
                sqlparser::ast::SelectItem::ExprWithAlias { alias, .. } => alias.value.clone(),
                sqlparser::ast::SelectItem::UnnamedExpr(expr) => {
                    extract_column_name_from_expr(expr)
                }
                sqlparser::ast::SelectItem::QualifiedWildcard(name, _) => {
                    format!("{}.*", name)
                }
                sqlparser::ast::SelectItem::Wildcard(_) => "*".to_string(),
            })
            .collect(),
        sqlparser::ast::SetExpr::SetOperation { left, .. } => extract_columns_from_set_expr(left),
        sqlparser::ast::SetExpr::Query(inner) => extract_columns_from_set_expr(inner.body.as_ref()),
        _ => vec![],
    }
}

fn extract_column_name_from_expr(expr: &sqlparser::ast::Expr) -> String {
    match expr {
        sqlparser::ast::Expr::Identifier(ident) => ident.value.clone(),
        sqlparser::ast::Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.clone())
            .unwrap_or_else(|| "?column?".to_string()),
        _ => "?column?".to_string(),
    }
}

fn text_field(name: &str) -> FieldInfo {
    FieldInfo::new(name.to_string(), None, None, Type::TEXT, FieldFormat::Text)
}

/// Resolve which fields to include, returning (name, pg_type) pairs.
fn resolve_fields(collection: &CollectionVersion, requested: &[String]) -> Vec<(String, Type)> {
    let use_all = requested.is_empty() || requested.iter().any(|f| f == "*");

    if use_all {
        collection
            .fields
            .iter()
            .filter(|f| f.kind.is_scalar())
            .map(|f| (f.name.clone(), field_kind_to_pg_type(&f.kind)))
            .collect()
    } else {
        requested
            .iter()
            .filter_map(|name| {
                if name == "_docID" {
                    return Some((name.clone(), Type::TEXT));
                }
                collection
                    .field_by_name(name)
                    .map(|f| (f.name.clone(), field_kind_to_pg_type(&f.kind)))
            })
            .collect()
    }
}

fn build_field_infos(fields: &[(String, Type)]) -> Vec<FieldInfo> {
    fields
        .iter()
        .map(|(name, pg_type)| {
            FieldInfo::new(name.clone(), None, None, pg_type.clone(), FieldFormat::Text)
        })
        .collect()
}

pub(crate) fn encode_value(
    encoder: &mut DataRowEncoder,
    value: Option<&JsonValue>,
    pg_type: &Type,
) -> PgWireResult<()> {
    match value {
        None | Some(JsonValue::Null) => encoder.encode_field(&None::<&str>),
        Some(JsonValue::Bool(b)) => encoder.encode_field(b),
        Some(JsonValue::Number(n)) => encode_number(encoder, n, pg_type),
        Some(JsonValue::String(s)) => encoder.encode_field(&s.as_str()),
        Some(JsonValue::Array(_)) | Some(JsonValue::Object(_)) => {
            let s = serde_json::to_string(value.unwrap())
                .map_err(|e| PgWireError::ApiError(Box::new(e)))?;
            encoder.encode_field(&s.as_str())
        }
    }
}

fn encode_number(
    encoder: &mut DataRowEncoder,
    n: &serde_json::Number,
    pg_type: &Type,
) -> PgWireResult<()> {
    match *pg_type {
        Type::INT8 => {
            let v = n.as_i64().unwrap_or(0);
            encoder.encode_field(&v)
        }
        Type::FLOAT4 => {
            let v = n.as_f64().unwrap_or(0.0) as f32;
            encoder.encode_field(&v)
        }
        Type::FLOAT8 => {
            let v = n.as_f64().unwrap_or(0.0);
            encoder.encode_field(&v)
        }
        _ => {
            let s = n.to_string();
            encoder.encode_field(&s.as_str())
        }
    }
}

/// Build FieldInfo metadata for all scalar fields in a collection.
///
/// Used by describe responses so clients know column types before execution.
pub fn build_field_infos_from_collection(collection: &CollectionVersion) -> Vec<FieldInfo> {
    let fields = resolve_fields(collection, &[]);
    build_field_infos(&fields)
}

/// Build FieldInfo metadata for specific columns from a collection.
///
/// Returns field infos matching the requested column names in order.
/// Columns not found in the collection are returned as TEXT type.
pub fn build_field_infos_for_columns(
    collection: &CollectionVersion,
    columns: &[String],
) -> Vec<FieldInfo> {
    columns
        .iter()
        .map(|col| {
            let pg_type = collection
                .field_by_name(col)
                .map(|f| field_kind_to_pg_type(&f.kind))
                .unwrap_or(Type::TEXT);
            FieldInfo::new(col.clone(), None, None, pg_type, FieldFormat::Text)
        })
        .collect()
}

/// Extract field names from a SELECT * or explicit column list.
pub fn extract_requested_fields(fields_str: &str) -> Vec<String> {
    fields_str
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}
