use std::sync::Arc;

use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use rapidhash::{HashSetExt, RapidHashSet};
use tracing::debug;

use crate::bridge::aggregate::GroupOutput;
use crate::bridge::{AggFunc, AggregateExpr, ConstantArgument, HavingOp, HavingPredicate};
use crate::encode;

use super::DefraQueryHandler;

impl DefraQueryHandler {
    pub(super) async fn handle_aggregate(
        &self,
        table_name: &str,
        aggregates: &[AggregateExpr],
        filter: Option<&str>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let mut result_values: Vec<(String, serde_json::Value)> = Vec::new();

        for agg in aggregates {
            if agg.distinct && agg.func == AggFunc::Count {
                let value = self
                    .count_distinct(table_name, agg, filter, txn_id, caller)
                    .await?;
                result_values.push((agg.alias.clone(), value));
                continue;
            }

            let gql_name = agg_func_name(&agg.func);
            let mut inner_args = Vec::new();
            if let Some(field) = &agg.field {
                inner_args.push(format!("field: \"{}\"", field));
            }
            if let Some(f) = filter {
                inner_args.push(format!("filter: {{{}}}", f));
            }
            let inner = if inner_args.is_empty() {
                String::new()
            } else {
                inner_args.join(", ")
            };
            let graphql = format!("query {{ {}({}: {{{}}}) }}", gql_name, table_name, inner);
            debug!(graphql = %graphql, "Executing aggregate query");

            let response = self.execute_graphql(&graphql, txn_id, caller).await?;

            if response.has_errors() {
                return Err(super::pg_error(
                    "XX000",
                    super::format_errors(&response.errors),
                ));
            }

            let mut value = response
                .data
                .as_ref()
                .and_then(|d| d.get(gql_name))
                .cloned()
                .unwrap_or(serde_json::Value::Number(0.into()));
            if agg.constant == Some(ConstantArgument::Distinct) {
                let present = value.as_i64().is_some_and(|count| count > 0);
                value = serde_json::Value::Number((present as i64).into());
            } else if agg.constant == Some(ConstantArgument::Null) {
                value = serde_json::Value::Number(0.into());
            }
            result_values.push((agg.alias.clone(), value));
        }

        encode_aggregate_response(&result_values)
    }

    async fn count_distinct(
        &self,
        table_name: &str,
        agg: &AggregateExpr,
        filter: Option<&str>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<serde_json::Value> {
        let field = agg.field.as_deref().unwrap_or("_docID");
        let filter_part = match filter {
            Some(f) => format!("(filter: {{{}}})", f),
            None => String::new(),
        };
        let graphql = format!("query {{ {}{} {{ {} }} }}", table_name, filter_part, field);
        debug!(graphql = %graphql, "Executing COUNT(DISTINCT) via field query");

        let response = self.execute_graphql(&graphql, txn_id, caller).await?;

        if response.has_errors() {
            return Err(super::pg_error(
                "XX000",
                super::format_errors(&response.errors),
            ));
        }

        let docs = response
            .data
            .as_ref()
            .and_then(|d| d.get(table_name))
            .and_then(|v| v.as_array());

        let count = match docs {
            Some(arr) => {
                let mut unique = RapidHashSet::new();
                for doc in arr {
                    let val = doc
                        .get(field)
                        .map(|v| match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .unwrap_or_default();
                    unique.insert(val);
                }
                unique.len() as i64
            }
            None => 0,
        };

        Ok(serde_json::Value::Number(count.into()))
    }

    pub(super) async fn group_fields(
        &self,
        table_name: &str,
        projection: &[GroupOutput],
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        let collection = self
            .session_collections(txn_id, caller)?
            .get_collection(table_name)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            .ok_or_else(|| {
                super::pg_error("42P01", format!("relation \"{table_name}\" does not exist"))
            })?;
        let mut fields = Vec::with_capacity(projection.len());
        for output in projection {
            let (name, ty) = match output {
                GroupOutput::Key { source, alias } => {
                    let ty = collection
                        .field_by_name(source)
                        .map(|field| crate::types::field_kind_to_pg_type(&field.kind))
                        .unwrap_or(Type::TEXT);
                    (alias.as_ref().unwrap_or(source), ty)
                }
                GroupOutput::Aggregate(agg) => {
                    let ty = match agg.func {
                        AggFunc::Avg => Type::FLOAT8,
                        _ => Type::INT8,
                    };
                    (&agg.alias, ty)
                }
            };
            fields.push(FieldInfo::new(
                name.clone(),
                None,
                None,
                ty,
                FieldFormat::Text,
            ));
        }
        Ok(fields)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_group_by(
        &self,
        table_name: &str,
        group_columns: &[String],
        projection: &[GroupOutput],
        filter: Option<&str>,
        having_filter: Option<&HavingPredicate>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        // DefraDB GROUP BY syntax:
        //   Collection(groupBy: [field]) { field COUNT(GROUP: {}) SUM(GROUP: {field: "col"}) }
        let group_by_str = group_columns
            .iter()
            .map(|c| format!("\"{}\"", c))
            .collect::<Vec<_>>()
            .join(", ");

        let mut args = vec![format!("groupBy: [{}]", group_by_str)];
        if let Some(f) = filter {
            args.push(format!("filter: {{{}}}", f));
        }

        let mut select_fields = Vec::new();
        for col in group_columns {
            select_fields.push(col.clone());
        }
        for agg in projection.iter().filter_map(GroupOutput::aggregate) {
            let gql_name = agg_func_name(&agg.func);
            let inner = if let Some(field) = &agg.field {
                format!("field: \"{}\"", field)
            } else {
                String::new()
            };
            select_fields.push(format!("{}(GROUP: {{{}}})", gql_name, inner));
        }

        let graphql = format!(
            "query {{ {}({}) {{ {} }} }}",
            table_name,
            args.join(", "),
            select_fields.join(" ")
        );

        debug!(graphql = %graphql, "Executing GROUP BY query");

        // Autocommit must not bind keys on one schema and fetch groups on
        // another. Only the statement-owned read transaction is discarded.
        let guard = match txn_id {
            Some(_) => None,
            None => Some(
                query::TransactionGuard::begin_as(
                    self.executor.as_ref(),
                    super::session_context(caller),
                    true,
                )
                .await
                .map_err(|e| super::pg_error("XX000", e.to_string()))?,
            ),
        };
        let txn_id = txn_id.or_else(|| {
            guard
                .as_ref()?
                .handle()
                .map(query::TransactionHandle::as_str)
        });
        let fields = self
            .group_fields(table_name, projection, txn_id, caller)
            .await?;
        let response = self.execute_graphql(graphql, txn_id, caller).await?;
        if let Some(guard) = guard {
            guard
                .discard()
                .await
                .map_err(|e| super::pg_error("XX000", e.to_string()))?;
        }

        if response.has_errors() {
            return Err(super::pg_error(
                "XX000",
                super::format_errors(&response.errors),
            ));
        }

        let docs = response
            .data
            .as_ref()
            .and_then(|data| data.get(table_name))
            .and_then(|value| value.as_array())
            .map_or(&[][..], Vec::as_slice);

        encode_grouped_response(docs, fields, projection, having_filter)
    }
}

fn agg_func_name(func: &AggFunc) -> &'static str {
    match func {
        AggFunc::Count => "COUNT",
        AggFunc::Sum => "SUM",
        AggFunc::Avg => "AVG",
        AggFunc::Min => "MIN",
        AggFunc::Max => "MAX",
    }
}

fn encode_aggregate_response(values: &[(String, serde_json::Value)]) -> PgWireResult<Response> {
    let field_infos: Vec<FieldInfo> = values
        .iter()
        .map(|(alias, val)| {
            let pg_type = match val {
                serde_json::Value::Number(n) if n.is_f64() => Type::FLOAT8,
                serde_json::Value::Number(_) => Type::INT8,
                _ => Type::TEXT,
            };
            FieldInfo::new(alias.clone(), None, None, pg_type, FieldFormat::Text)
        })
        .collect();

    let schema = Arc::new(field_infos);
    let mut encoder = DataRowEncoder::new(schema.clone());

    for (_alias, val) in values {
        match val {
            serde_json::Value::Number(n) if n.is_f64() => {
                encoder.encode_field(&n.as_f64().unwrap_or(0.0))?;
            }
            serde_json::Value::Number(n) => {
                encoder.encode_field(&n.as_i64().unwrap_or(0))?;
            }
            serde_json::Value::String(s) => {
                encoder.encode_field(&s.as_str())?;
            }
            serde_json::Value::Null => {
                encoder.encode_field(&None::<&str>)?;
            }
            other => {
                let s = other.to_string();
                encoder.encode_field(&s.as_str())?;
            }
        }
    }

    let row = encoder.take_row();
    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(vec![Ok(row)]),
    )))
}

fn encode_grouped_response(
    docs: &[serde_json::Value],
    field_infos: Vec<FieldInfo>,
    projection: &[GroupOutput],
    having_filter: Option<&HavingPredicate>,
) -> PgWireResult<Response> {
    let schema = Arc::new(field_infos);
    let mut rows = Vec::new();

    for doc in docs {
        // Apply HAVING filter
        if let Some(having) = having_filter {
            if !evaluate_having(doc, having) {
                continue;
            }
        }

        let mut encoder = DataRowEncoder::new(schema.clone());

        for (output, field) in projection.iter().zip(schema.iter()) {
            let agg = match output {
                GroupOutput::Key { source, .. } => {
                    encode::encode_value(&mut encoder, doc.get(source), field.datatype())?;
                    continue;
                }
                GroupOutput::Aggregate(agg) => agg,
            };
            if agg.constant == Some(ConstantArgument::Distinct) {
                encoder.encode_field(&1_i64)?;
                continue;
            }
            if agg.constant == Some(ConstantArgument::Null) {
                encoder.encode_field(&0_i64)?;
                continue;
            }
            let gql_name = agg_func_name(&agg.func);
            let val = doc.get(gql_name);
            match val {
                Some(serde_json::Value::Number(n)) if n.is_f64() => {
                    encoder.encode_field(&n.as_f64().unwrap_or(0.0))?;
                }
                Some(serde_json::Value::Number(n)) => {
                    encoder.encode_field(&n.as_i64().unwrap_or(0))?;
                }
                _ => {
                    encoder.encode_field(&0_i64)?;
                }
            }
        }

        rows.push(Ok(encoder.take_row()));
    }

    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(rows),
    )))
}

fn evaluate_having(doc: &serde_json::Value, having: &HavingPredicate) -> bool {
    match having {
        HavingPredicate::And(children) => {
            evaluate_having(doc, &children.0) && evaluate_having(doc, &children.1)
        }
        HavingPredicate::Or(children) => {
            evaluate_having(doc, &children.0) || evaluate_having(doc, &children.1)
        }
        HavingPredicate::Compare(agg, op, threshold) => {
            let value = doc
                .get(agg_func_name(agg))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            evaluate_single_having(value, op, *threshold)
        }
    }
}

fn evaluate_single_having(value: f64, op: &HavingOp, threshold: f64) -> bool {
    match op {
        HavingOp::Eq => value == threshold,
        HavingOp::Ne => value != threshold,
        HavingOp::Ge => value >= threshold,
        HavingOp::Le => value <= threshold,
        HavingOp::Gt => value > threshold,
        HavingOp::Lt => value < threshold,
    }
}

#[cfg(test)]
mod tests {
    use super::evaluate_having;
    use crate::bridge::{sql_to_graphql, AggFunc, SqlStatement};

    fn parse_with_projection(projection: &str, having: &str) -> crate::Result<SqlStatement> {
        let sql =
            format!("SELECT bucket, {projection} FROM Readings GROUP BY bucket HAVING {having}");
        sql_to_graphql(&sql)
    }

    fn parse(having: &str) -> crate::Result<SqlStatement> {
        parse_with_projection("COUNT(*), AVG(discount)", having)
    }

    fn keeps(having: &str, avg: f64) -> bool {
        let SqlStatement::GroupBy {
            having_filter: Some(filter),
            ..
        } = parse(having).unwrap()
        else {
            panic!("expected a grouped HAVING predicate");
        };
        let doc = serde_json::json!({ "COUNT": 2, "AVG": avg });
        evaluate_having(&doc, &filter)
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.exact_equality")]
    fn having_tiny_average_is_not_zero() {
        for (average, expected) in [
            (0.0, (true, false)),
            (1e-17, (false, true)),
            (f64::EPSILON, (false, true)),
        ] {
            assert_eq!(
                (
                    keeps("AVG(discount) = 0", average),
                    keeps("AVG(discount) <> 0", average)
                ),
                expected,
                "AVG(discount) = {average}",
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.compound_predicates")]
    fn having_preserves_compound_operator_precedence() {
        assert!(keeps(
            "AVG(discount) = 0 OR COUNT(*) = 1 AND COUNT(*) = 2",
            0.0
        ));
        assert!(!keeps(
            "(AVG(discount) = 0 OR COUNT(*) = 1) AND COUNT(*) = 1",
            0.0
        ));
        assert!(keeps("AVG(discount) <= -1 AND COUNT(*) >= 2", -1.0));
        assert_having_error(
            "AVG(discount)",
            "AVG(discount) + 0",
            "unsupported HAVING operator: +",
        );
        assert_having_error(
            "AVG(discount)",
            "bucket",
            "unsupported HAVING expression: bucket",
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
    fn having_binds_parenthesized_aggregate_and_column() {
        assert!(keeps("(AVG((discount))) = 0", 0.0));
        assert!(!keeps("(AVG((discount))) = 0", 1.0));

        let sql = parse_with_projection("(AVG((discount))) AS mean", "AVG(discount) = 0").unwrap();
        let SqlStatement::GroupBy {
            projection,
            having_filter: Some(filter),
            ..
        } = sql
        else {
            panic!("expected a grouped HAVING predicate");
        };
        let agg = projection[1].aggregate().unwrap();
        assert_eq!(agg.func, AggFunc::Avg);
        assert_eq!(agg.field.as_deref(), Some("discount"));
        assert!(evaluate_having(&serde_json::json!({ "AVG": 0.0 }), &filter));
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
    fn having_refuses_unbound_ambiguous_and_reversed_comparisons() {
        for (projection, having, message) in [
            (
                "AVG(discount)",
                "AVG(other) = 0",
                "HAVING aggregate must match a uniquely projected function: AVG(other)",
            ),
            (
                "COUNT(*)",
                "AVG(discount) = 0",
                "HAVING aggregate must match a uniquely projected function: AVG(discount)",
            ),
            (
                "bucket AS label",
                "AVG(discount) = 0",
                "HAVING aggregate must match a uniquely projected function: AVG(discount)",
            ),
            (
                "COUNT(discount)",
                "COUNT(*) = 0",
                "HAVING aggregate must match a uniquely projected function: COUNT(*)",
            ),
            (
                "AVG(discount), AVG(other)",
                "AVG(discount) = 0",
                "HAVING aggregate must match a uniquely projected function: AVG(discount)",
            ),
            (
                "AVG(discount)",
                "0 = AVG(discount)",
                "HAVING requires an aggregate on the left",
            ),
            (
                "AVG(discount)",
                "AVG(discount) = '0'",
                "HAVING requires a finite numeric literal on the right",
            ),
            (
                "AVG(discount)",
                "AVG(discount) = 1e999",
                "HAVING requires a finite numeric literal on the right",
            ),
        ] {
            assert_having_error(projection, having, message);
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
    fn having_refuses_modifiers_on_either_function() {
        for modified in [
            "COUNT(*) FILTER (WHERE discount < 1)",
            "COUNT(*) OVER ()",
            "COUNT(ALL discount)",
            "COUNT(DISTINCT discount)",
            "COUNT(discount ORDER BY discount)",
        ] {
            let message = "HAVING aggregates do not support function modifiers";
            assert_having_error("COUNT(*)", &format!("{modified} < 3"), message);
            assert_having_error(modified, "COUNT(*) < 3", message);
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
    fn having_refuses_ambiguous_arguments_on_either_function() {
        for invalid in [
            "COUNT()",
            "COUNT(1)",
            "COUNT(discount + 1)",
            "COUNT(discount, bucket)",
            "AVG(*)",
        ] {
            let message = "HAVING aggregates require one column argument or COUNT(*)";
            assert_having_error("COUNT(*)", &format!("{invalid} = 0"), message);
            assert_having_error(invalid, "COUNT(*) = 0", message);
        }
    }

    fn assert_having_error(projection: &str, having: &str, message: &str) {
        let err = parse_with_projection(projection, having).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("unsupported SQL: {message}"),
            "SELECT bucket, {projection} ... HAVING {having}"
        );
    }
}
