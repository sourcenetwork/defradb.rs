use std::sync::Arc;

use futures::stream;
use identity::auth::Caller;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::PgWireResult;
use rapidhash::{HashSetExt, RapidHashSet};
use tracing::debug;

use crate::bridge::{AggFunc, AggregateExpr, ConstantArgument, HavingOp, HavingPredicate};

use super::DefraQueryHandler;

impl DefraQueryHandler {
    pub(super) async fn handle_aggregate(
        &self,
        table_name: &str,
        aggregates: &[AggregateExpr],
        filter: Option<&str>,
        having_filter: Option<&HavingPredicate>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let mut result_values = Vec::with_capacity(aggregates.len());

        for agg in aggregates {
            if agg.distinct && agg.func == AggFunc::Count {
                let value = self
                    .count_distinct(table_name, agg, filter, txn_id, caller)
                    .await?;
                result_values.push((agg, value));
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

            let mut value = match response
                .data
                .and_then(|mut data| data.get_mut(gql_name).map(serde_json::Value::take))
            {
                Some(value) => value,
                None if having_filter.is_some() => {
                    return Err(super::pg_error(
                        "XX000",
                        format!("missing HAVING result for {gql_name}"),
                    ))
                }
                None => serde_json::Value::Number(0.into()),
            };
            if agg.constant == Some(ConstantArgument::Distinct) {
                let present = value.as_i64().is_some_and(|count| count > 0);
                value = serde_json::Value::Number((present as i64).into());
            } else if agg.constant == Some(ConstantArgument::Null) {
                value = serde_json::Value::Number(0.into());
            }
            result_values.push((agg, value));
        }

        encode_aggregate_response(&result_values, having_filter)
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_group_by(
        &self,
        table_name: &str,
        group_columns: &[String],
        aggregates: &[AggregateExpr],
        _non_agg_columns: &[String],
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
        for agg in aggregates {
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

        let response = self.execute_graphql(&graphql, txn_id, caller).await?;

        if response.has_errors() {
            return Err(super::pg_error(
                "XX000",
                super::format_errors(&response.errors),
            ));
        }

        let data = match &response.data {
            Some(d) => d,
            None => return Ok(crate::encode::encode_empty_response("SELECT 0")),
        };

        let docs = match data.get(table_name) {
            Some(serde_json::Value::Array(arr)) => arr,
            _ => return Ok(crate::encode::encode_empty_response("SELECT 0")),
        };

        encode_grouped_response(docs, group_columns, aggregates, having_filter)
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

fn encode_aggregate_response(
    values: &[(&AggregateExpr, serde_json::Value)],
    having_filter: Option<&HavingPredicate>,
) -> PgWireResult<Response> {
    let field_infos: Vec<FieldInfo> = values
        .iter()
        .map(|(agg, val)| {
            let pg_type = match val {
                serde_json::Value::Number(n) if n.is_f64() => Type::FLOAT8,
                serde_json::Value::Number(_) => Type::INT8,
                _ => Type::TEXT,
            };
            FieldInfo::new(agg.alias.clone(), None, None, pg_type, FieldFormat::Text)
        })
        .collect();

    let schema = Arc::new(field_infos);
    if let Some(having) = having_filter {
        if !evaluate_having(values, having)? {
            return Ok(Response::Query(QueryResponse::new(schema, stream::empty())));
        }
    }
    let mut encoder = DataRowEncoder::new(schema.clone());

    for (_, val) in values {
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
        stream::iter([Ok(row)]),
    )))
}

fn encode_grouped_response(
    docs: &[serde_json::Value],
    group_columns: &[String],
    aggregates: &[AggregateExpr],
    having_filter: Option<&HavingPredicate>,
) -> PgWireResult<Response> {
    let mut field_infos = Vec::new();
    for col in group_columns {
        field_infos.push(FieldInfo::new(
            col.clone(),
            None,
            None,
            Type::TEXT,
            FieldFormat::Text,
        ));
    }
    for agg in aggregates {
        let pg_type = match agg.func {
            AggFunc::Count => Type::INT8,
            AggFunc::Avg => Type::FLOAT8,
            _ => Type::INT8,
        };
        field_infos.push(FieldInfo::new(
            agg.alias.clone(),
            None,
            None,
            pg_type,
            FieldFormat::Text,
        ));
    }

    let schema = Arc::new(field_infos);
    let mut rows = Vec::new();

    for doc in docs {
        // Apply HAVING filter
        if let Some(having) = having_filter {
            if !evaluate_having(doc, having)? {
                continue;
            }
        }

        let mut encoder = DataRowEncoder::new(schema.clone());

        for col in group_columns {
            let val = doc.get(col);
            match val {
                Some(serde_json::Value::String(s)) => encoder.encode_field(&s.as_str())?,
                Some(serde_json::Value::Number(n)) => {
                    encoder.encode_field(&n.as_i64().unwrap_or(0))?
                }
                Some(serde_json::Value::Null) | None => encoder.encode_field(&None::<&str>)?,
                Some(other) => {
                    let s = other.to_string();
                    encoder.encode_field(&s.as_str())?;
                }
            }
        }

        for agg in aggregates {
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
                Some(serde_json::Value::Null) => encoder.encode_field(&None::<&str>)?,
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

trait HavingValues {
    fn aggregate_value(&self, func: &AggFunc) -> Option<&serde_json::Value>;
}

impl HavingValues for serde_json::Value {
    fn aggregate_value(&self, func: &AggFunc) -> Option<&serde_json::Value> {
        self.get(agg_func_name(func))
    }
}

// Translation already checked that each referenced function has one matching
// projection. Its public alias need not match the backend's function name.
impl HavingValues for [(&AggregateExpr, serde_json::Value)] {
    fn aggregate_value(&self, func: &AggFunc) -> Option<&serde_json::Value> {
        self.iter()
            .find(|(agg, _)| agg.func == *func)
            .map(|(_, value)| value)
    }
}

/// HAVING only keeps SQL TRUE. For comparisons combined with AND and OR,
/// tracking truth suffices: neither FALSE nor UNKNOWN can satisfy a branch.
fn evaluate_having<Row>(doc: &Row, having: &HavingPredicate) -> PgWireResult<bool>
where
    Row: HavingValues + ?Sized,
{
    match having {
        // Check both operands so a malformed result never depends on branch order.
        HavingPredicate::And(children) => {
            Ok(evaluate_having(doc, &children.0)? & evaluate_having(doc, &children.1)?)
        }
        HavingPredicate::Or(children) => {
            Ok(evaluate_having(doc, &children.0)? | evaluate_having(doc, &children.1)?)
        }
        HavingPredicate::Compare(agg, op, threshold) => {
            let name = agg_func_name(agg);
            let value = doc.aggregate_value(agg).ok_or_else(|| {
                super::pg_error("XX000", format!("missing HAVING result for {name}"))
            })?;
            if value.is_null() {
                return Ok(false);
            }
            let number = value.as_f64().ok_or_else(|| {
                super::pg_error("XX000", format!("invalid numeric HAVING result for {name}"))
            })?;
            Ok(evaluate_single_having(number, op, *threshold))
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
        evaluate_having(&doc, &filter).unwrap()
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.null_comparison")]
    fn having_keeps_only_true_groups_and_preserves_aggregate_nulls() {
        use futures::{FutureExt, TryStreamExt};
        use pgwire::api::results::Response;
        use pgwire::error::PgWireError;
        use serde_json::json;

        let filter = |predicate: &str, docs: &[serde_json::Value]| {
            let SqlStatement::GroupBy {
                group_columns,
                aggregates,
                having_filter: Some(having),
                ..
            } = parse_with_projection("MIN(rate), COUNT(*)", predicate).unwrap()
            else {
                panic!("expected a grouped predicate");
            };
            super::encode_grouped_response(docs, &group_columns, &aggregates, Some(&having))
        };
        let docs = [
            json!({"bucket":"a", "MIN":null, "COUNT":1}),
            json!({"bucket":"b", "MIN":0, "COUNT":2}),
            json!({"bucket":"c", "MIN":2, "COUNT":3}),
        ];
        for (predicate, expected) in [
            ("MIN(rate) < 1", "b"),
            ("MIN(rate) <> 2", "b"),
            ("MIN(rate) < 1 AND COUNT(*) > 0", "b"),
            ("MIN(rate) < 1 OR COUNT(*) = 1", "ab"),
            ("COUNT(*) = 1 OR MIN(rate) < 1", "ab"),
            ("MIN(rate) < 1 OR COUNT(*) < 1", "b"),
            ("MIN(rate) < 1 AND COUNT(*) < 1", ""),
        ] {
            let Response::Query(mut response) = filter(predicate, &docs).unwrap() else {
                panic!("expected grouped rows");
            };
            let rows = response
                .data_rows()
                .try_collect::<Vec<_>>()
                .now_or_never()
                .unwrap()
                .unwrap();
            assert_eq!(rows.len(), expected.len(), "{predicate}");
            for (row, bucket) in rows.iter().zip(expected.bytes()) {
                // Each text field starts with its signed big-endian length. A
                // qualifying null minimum has length -1, not a one-byte zero.
                let fields: &[u8] = match bucket {
                    b'a' => b"\0\0\0\x01a\xff\xff\xff\xff\0\0\0\x011",
                    b'b' => b"\0\0\0\x01b\0\0\0\x010\0\0\0\x012",
                    _ => unreachable!(),
                };
                assert_eq!(row.data.as_ref(), fields, "{predicate}");
            }
        }
        for (doc, expected) in [
            (json!({"COUNT":1}), "missing HAVING result for MIN"),
            (
                json!({"COUNT":1,"MIN":"bad"}),
                "invalid numeric HAVING result for MIN",
            ),
        ] {
            let Err(PgWireError::UserError(error)) =
                filter("COUNT(*) = 1 OR MIN(rate) < 1", &[doc])
            else {
                panic!("expected an invalid response error");
            };
            assert_eq!(error.code, "XX000");
            assert_eq!(error.message, expected);
        }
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
            aggregates,
            having_filter: Some(filter),
            ..
        } = sql
        else {
            panic!("expected a grouped HAVING predicate");
        };
        assert_eq!(aggregates[0].func, AggFunc::Avg);
        assert_eq!(aggregates[0].field.as_deref(), Some("discount"));
        assert!(evaluate_having(&serde_json::json!({ "AVG": 0.0 }), &filter).unwrap());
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
