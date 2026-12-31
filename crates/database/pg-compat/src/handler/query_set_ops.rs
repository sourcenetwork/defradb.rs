use std::sync::Arc;

use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use query::CollectionProvider;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value;
use sqlparser::ast::{Query, Select, SelectItem};
use tracing::debug;

use crate::bridge::{self, SetOp};
use crate::encode;
use crate::types::field_kind_to_pg_type;

use super::query_join::Key;
use super::{format_errors, pg_error, translation_error, DefraQueryHandler};

struct Column<'sql> {
    source: String,
    alias: Option<&'sql str>,
    ty: Type,
}

struct SetArm<'sql> {
    query: &'sql Query,
    select: &'sql Select,
    table: String,
    collection: Arc<CollectionVersion>,
    columns: Vec<Column<'sql>>,
}

impl<'sql> SetArm<'sql> {
    async fn bind(query: &'sql Query, collections: &dyn CollectionProvider) -> PgWireResult<Self> {
        let (query, select) = bridge::set_ops::operand(query).map_err(translation_error)?;
        let table =
            bridge::extract_table_name(&select.from[0].relation).map_err(translation_error)?;
        let collection = collections
            .get_collection(&table)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            .ok_or_else(|| pg_error("42P01", format!(r#"relation "{table}" does not exist"#)))?;
        let mut columns = Vec::new();
        for item in &select.projection {
            let (expr, alias) = match item {
                SelectItem::UnnamedExpr(expr) => (expr, None),
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.as_str())),
                SelectItem::Wildcard(_) => {
                    for field in collection.fields.iter().filter(|f| f.kind.is_scalar()) {
                        columns.push(Column {
                            source: field.name.clone(),
                            alias: None,
                            ty: field_kind_to_pg_type(&field.kind),
                        });
                    }
                    continue;
                }
                _ => {
                    return Err(translation_error(crate::PgCompatError::UnsupportedSql(
                        format!("unsupported SELECT item: {item}"),
                    )))
                }
            };
            let source = bridge::expr::projection_expr_to_field(expr).map_err(translation_error)?;
            let ty = if source == "_docID" {
                Type::TEXT
            } else {
                let field = collection.field_by_name(&source).ok_or_else(|| {
                    pg_error("42703", format!(r#"column "{source}" does not exist"#))
                })?;
                field_kind_to_pg_type(&field.kind)
            };
            columns.push(Column { source, alias, ty });
        }
        Ok(Self {
            query,
            select,
            table,
            collection,
            columns,
        })
    }

    fn translate_set_arm(&self) -> PgWireResult<String> {
        // Fetch each source once. Its occurrences and labels only belong to SQL.
        let mut seen = RapidHashSet::new();
        let mut fields = String::new();
        for column in &self.columns {
            if seen.insert(&column.source) {
                if !fields.is_empty() {
                    fields.push(' ');
                }
                fields.push_str(&column.source);
            }
        }
        let types = self
            .select
            .selection
            .as_ref()
            .map(|_| DefraQueryHandler::field_types(&self.collection));
        bridge::dml::select_graphql(
            self.query,
            self.select,
            &self.table,
            &fields,
            types.as_ref(),
        )
        .map_err(translation_error)
    }
}

struct BoundSet<'sql> {
    fields: Vec<FieldInfo>,
    left: SetArm<'sql>,
    right: SetArm<'sql>,
}

fn common_type(left: &Type, right: &Type, operator: &str) -> PgWireResult<Type> {
    if left == right {
        return Ok(left.clone());
    }
    match (left, right) {
        (&Type::FLOAT8, &Type::INT8 | &Type::FLOAT4)
        | (&Type::INT8 | &Type::FLOAT4, &Type::FLOAT8) => Ok(Type::FLOAT8),
        (&Type::FLOAT4, &Type::INT8) | (&Type::INT8, &Type::FLOAT4) => Ok(Type::FLOAT4),
        _ => Err(pg_error(
            "42804",
            format!(
                "{operator} types {} and {} cannot be matched",
                encode::pg_type_name(left),
                encode::pg_type_name(right)
            ),
        )),
    }
}

impl DefraQueryHandler {
    async fn bind_set_operation<'sql>(
        &self,
        left_query: &'sql Query,
        right_query: &'sql Query,
        op: &SetOp,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<BoundSet<'sql>> {
        let collections = self.session_collections(txn_id, caller)?;
        let left = SetArm::bind(left_query, collections.as_ref()).await?;
        let right = SetArm::bind(right_query, collections.as_ref()).await?;
        let operator = match op {
            SetOp::Union | SetOp::UnionAll => "UNION",
            SetOp::Intersect => "INTERSECT",
            SetOp::Except => "EXCEPT",
        };
        if left.columns.len() != right.columns.len() {
            return Err(pg_error(
                "42601",
                format!("each {operator} query must have the same number of columns"),
            ));
        }
        let mut fields = Vec::with_capacity(left.columns.len());
        for (a, b) in left.columns.iter().zip(&right.columns) {
            let ty = common_type(&a.ty, &b.ty, operator)?;
            fields.push(FieldInfo::new(
                a.alias.unwrap_or(&a.source).to_owned(),
                None,
                None,
                ty,
                FieldFormat::Text,
            ));
        }
        Ok(BoundSet {
            fields,
            left,
            right,
        })
    }

    pub(super) async fn describe_set_operation(
        &self,
        left: &Query,
        right: &Query,
        op: &SetOp,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(self
            .bind_set_operation(left, right, op, txn_id, caller)
            .await?
            .fields)
    }

    async fn read_set_arm(
        &self,
        arm: &SetArm<'_>,
        fields: &[FieldInfo],
        graphql: String,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Value>> {
        let response = self.execute_graphql(graphql, txn_id, caller).await?;
        if response.has_errors() {
            return Err(pg_error("XX000", format_errors(&response.errors)));
        }
        let Some(Value::Array(mut rows)) = response
            .data
            .and_then(|mut data| data.get_mut(&arm.table).map(Value::take))
        else {
            return Ok(Vec::new());
        };
        // JSON spells a REAL with its shortest decimal. Restore the stored
        // binary32 before both set comparison and double-precision output.
        for (column, field) in arm.columns.iter().zip(fields) {
            if column.ty != Type::FLOAT4 || *field.datatype() != Type::FLOAT8 {
                continue;
            }
            for row in &mut rows {
                let Some(cell) = row.get_mut(&column.source) else {
                    continue;
                };
                if let Some(number) = cell.as_f64() {
                    *cell = Value::from(f64::from(number as f32));
                }
            }
        }
        Ok(rows)
    }

    pub(super) async fn handle_set_operation(
        &self,
        left_query: &Query,
        right_query: &Query,
        op: &SetOp,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let BoundSet {
            fields,
            left,
            right,
        } = self
            .bind_set_operation(left_query, right_query, op, txn_id, caller)
            .await?;
        let left_graphql = left.translate_set_arm()?;
        let right_graphql = right.translate_set_arm()?;
        debug!(left = %left_graphql, right = %right_graphql, "Executing set operation");
        let left_docs = self
            .read_set_arm(&left, &fields, left_graphql, txn_id, caller)
            .await?;
        let right_docs = self
            .read_set_arm(&right, &fields, right_graphql, txn_id, caller)
            .await?;
        apply_set_op(
            &left.columns,
            &left_docs,
            &right.columns,
            &right_docs,
            fields,
            op,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_subquery(
        &self,
        outer_table: &str,
        outer_filter: Option<&str>,
        outer_fields: &str,
        inner_table: &str,
        inner_column: &str,
        join_column: &str,
        negated: bool,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        // Execute inner query to get values
        let inner_graphql = format!("query {{ {} {{ {} }} }}", inner_table, inner_column);

        debug!(graphql = %inner_graphql, "Executing subquery inner");

        let inner_response = self.execute_graphql(&inner_graphql, txn_id, caller).await?;

        let inner_docs = inner_response
            .data
            .as_ref()
            .and_then(|d| d.get(inner_table))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let inner_values: Vec<String> = inner_docs
            .iter()
            .filter_map(|doc| {
                doc.get(inner_column).and_then(|v| match v {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
            })
            .collect();

        // Build outer query with _in or _nin filter
        let op = if negated { "_nin" } else { "_in" };
        let in_values = inner_values
            .iter()
            .map(|v| format!("\"{}\"", v))
            .collect::<Vec<_>>()
            .join(", ");

        let mut filter_parts = Vec::new();
        filter_parts.push(format!("{}: {{{}: [{}]}}", join_column, op, in_values));
        if let Some(f) = outer_filter {
            filter_parts.push(f.to_string());
        }

        let outer_graphql = format!(
            "query {{ {}(filter: {{{}}}) {{ {} }} }}",
            outer_table,
            filter_parts.join(", "),
            outer_fields
        );

        debug!(graphql = %outer_graphql, "Executing subquery outer");

        self.handle_query_single(&outer_graphql, txn_id, caller)
            .await
    }
}

fn apply_set_op(
    left: &[Column<'_>],
    left_docs: &[Value],
    right: &[Column<'_>],
    right_docs: &[Value],
    fields: Vec<FieldInfo>,
    op: &SetOp,
) -> PgWireResult<Response> {
    let schema = Arc::new(fields);
    let mut rows = Vec::new();
    let mut emit = |columns: &[Column<'_>], doc: &Value| -> PgWireResult<()> {
        let mut encoder = DataRowEncoder::new(schema.clone());
        for (column, field) in columns.iter().zip(schema.iter()) {
            encode::encode_value(&mut encoder, doc.get(&column.source), field.datatype())?;
        }
        rows.push(Ok(encoder.take_row()));
        Ok(())
    };
    let mut keys = RapidHashSet::new();
    let key = |columns: &[Column<'_>], doc| row_key(columns, doc, &schema);
    match op {
        SetOp::UnionAll | SetOp::Union => {
            for (columns, docs) in [(left, left_docs), (right, right_docs)] {
                for doc in docs {
                    if *op == SetOp::UnionAll || keys.insert(key(columns, doc)?) {
                        emit(columns, doc)?;
                    }
                }
            }
        }
        SetOp::Intersect | SetOp::Except => {
            for doc in right_docs {
                keys.insert(key(right, doc)?);
            }
            for doc in left_docs {
                let row = key(left, doc)?;
                // Remove a match once, or remember a new left-only key once.
                let keep = if *op == SetOp::Intersect {
                    keys.remove(&row)
                } else {
                    keys.insert(row)
                };
                if keep {
                    emit(left, doc)?;
                }
            }
        }
    }
    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(rows),
    )))
}

fn row_key<'row>(
    columns: &[Column<'_>],
    doc: &'row Value,
    fields: &[FieldInfo],
) -> PgWireResult<Vec<Key<'row>>> {
    columns
        .iter()
        .zip(fields)
        .map(|(column, field)| {
            Key::new(
                field.datatype(),
                doc.get(&column.source).unwrap_or(&Value::Null),
            )
        })
        .collect()
}
