use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::error::PgWireResult;
use schema::FieldKind;
use serde_json::Value;
use sqlparser::ast::{
    BinaryOperator, Expr, GroupByExpr, Ident, Query, Select, SelectItem, SetExpr,
};

use crate::bridge::join::{join_selection, JoinSelection};
use crate::handler::having::{plan::Plan, Input};
use crate::identifier::FoldedIdent as _;

use super::bind::JoinPlan;
use super::{DefraQueryHandler, JoinColumn, JoinSource, JoinWalker};

fn select(query: &Query) -> PgWireResult<&Select> {
    let query = crate::bridge::unwrap_query(query);
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(super::pg_error(
            "42601",
            "unsupported SQL: HAVING requires SELECT".into(),
        ));
    };
    Ok(select)
}

fn selection(select: &Select) -> PgWireResult<JoinSelection> {
    let mut raw = select.clone();
    raw.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
    raw.having = None;
    raw.projection = vec![SelectItem::Wildcard(Default::default())];
    join_selection(&raw).map_err(|error| super::pg_error("42601", error.to_string()))
}

fn inputs(sources: &[JoinSource<'_>], columns: &[JoinColumn<'_>]) -> Vec<Input> {
    columns
        .iter()
        .map(|column| Input {
            source: sources[column.source].alias.into(),
            field: column.field.into(),
            datatype: column.pg_type.clone(),
        })
        .collect()
}

fn peel(mut expression: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expression {
        expression = inner;
    }
    expression
}

fn queryable_field(source: &JoinSource<'_>, field: &str) -> bool {
    source
        .collection
        .field_by_name(field)
        .is_some_and(|description| {
            description.kind.is_scalar() || matches!(&description.kind, FieldKind::ScalarArray(_))
        })
}

fn source_for_column(sources: &[JoinSource<'_>], parts: &[Ident]) -> Option<usize> {
    let field = parts.last()?.folded();
    let matches = if parts.len() >= 2 {
        let qualifier = parts[parts.len() - 2].folded();
        let by_alias = sources.iter().any(|source| source.alias == qualifier);
        sources
            .iter()
            .enumerate()
            .filter(|(_, source)| {
                (if by_alias {
                    source.alias == qualifier
                } else {
                    source.collection.name == qualifier
                }) && queryable_field(source, &field)
            })
            .collect::<Vec<_>>()
    } else {
        sources
            .iter()
            .enumerate()
            .filter(|(_, source)| queryable_field(source, &field))
            .collect::<Vec<_>>()
    };
    match matches.as_slice() {
        [(index, _)] => Some(*index),
        _ => None,
    }
}

fn only_primary(expression: &Expr, sources: &[JoinSource<'_>]) -> bool {
    match peel(expression) {
        Expr::Identifier(identifier) => {
            source_for_column(sources, std::slice::from_ref(identifier)) == Some(0)
        }
        Expr::CompoundIdentifier(parts) => source_for_column(sources, parts) == Some(0),
        Expr::Value(_) => true,
        Expr::BinaryOp { left, right, .. } => {
            only_primary(left, sources) && only_primary(right, sources)
        }
        Expr::UnaryOp { expr, .. } | Expr::IsNull(expr) | Expr::IsNotNull(expr) => {
            only_primary(expr, sources)
        }
        Expr::InList { expr, list, .. } => {
            only_primary(expr, sources) && list.iter().all(|value| only_primary(value, sources))
        }
        Expr::Like { expr, pattern, .. } | Expr::ILike { expr, pattern, .. } => {
            only_primary(expr, sources) && only_primary(pattern, sources)
        }
        Expr::Between {
            expr, low, high, ..
        } => {
            only_primary(expr, sources) && only_primary(low, sources) && only_primary(high, sources)
        }
        Expr::Cast { expr, .. } => only_primary(expr, sources),
        _ => false,
    }
}

fn conjuncts<'expression>(expression: &'expression Expr, output: &mut Vec<&'expression Expr>) {
    match peel(expression) {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            conjuncts(left, output);
            conjuncts(right, output);
        }
        expression => output.push(expression),
    }
}

fn primary_filter(select: &Select, sources: &[JoinSource<'_>]) -> Option<String> {
    let mut terms = Vec::new();
    conjuncts(select.selection.as_ref()?, &mut terms);
    let filters = terms
        .into_iter()
        .filter(|term| only_primary(term, sources))
        .filter_map(|term| crate::bridge::translate_where(term).ok())
        .collect::<Vec<_>>();
    match filters.as_slice() {
        [] => None,
        [filter] => Some(filter.clone()),
        filters => Some(format!(
            "_and: [{}]",
            filters
                .iter()
                .map(|filter| format!("{{{filter}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

impl DefraQueryHandler {
    pub(in crate::handler) async fn describe_join_having(
        &self,
        query: &Query,
    ) -> PgWireResult<Vec<FieldInfo>> {
        let query = crate::bridge::unwrap_query(query);
        let select = select(query)?;
        let selection = selection(select)?;
        let sources = self.join_sources(&selection).await?;
        let bound = JoinPlan::bind_having(&sources, &selection)?;
        Plan::describe(query, &inputs(&sources, &bound.columns))
    }

    pub(in crate::handler) async fn handle_join_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let query = crate::bridge::unwrap_query(query);
        let select = select(query)?;
        let selection = selection(select)?;
        let sources = self.join_sources(&selection).await?;
        let bound = JoinPlan::bind_having(&sources, &selection)?;
        let inputs = inputs(&sources, &bound.columns);
        let mut plan = Plan::bind(query, &inputs)?;
        if plan.returns_no_rows() {
            return plan.finish();
        }
        let slots = plan.input_slots();
        let requested = bound
            .columns
            .iter()
            .enumerate()
            .filter(|(index, _)| slots.contains(index))
            .map(|(_, column)| column.clone())
            .collect::<Vec<_>>();
        let filter = primary_filter(select, &sources);
        let documents = self
            .fetch_join_documents(
                &selection,
                &requested,
                &bound.joins,
                filter.as_deref(),
                txn_id,
                caller,
            )
            .await?;
        let mut walker = JoinWalker::from_joins(&sources, &bound.joins, &documents);
        while walker.advance() {
            let row = bound
                .columns
                .iter()
                .map(|column| walker.value(column).cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>();
            plan.push(&row)?;
        }
        plan.finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures::{FutureExt, TryStreamExt};
    use pgwire::api::Type;
    use serde_json::json;

    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.postgres.group.join.having")]
    fn array_group_keys_are_bound_in_grouped_joins() {
        let sources = [
            JoinSource {
                alias: "p",
                collection: Arc::new(
                    query::parse_sdl("type Person { id: String tags: [String] }")
                        .unwrap()
                        .remove(0),
                ),
            },
            JoinSource {
                alias: "o",
                collection: Arc::new(
                    query::parse_sdl("type Purchase { owner: String }")
                        .unwrap()
                        .remove(0),
                ),
            },
        ];
        let sql = "SELECT p.tags, COUNT(*) FROM Person p \
                   INNER JOIN Purchase o ON p.id = o.owner \
                   GROUP BY p.tags HAVING COUNT(*) > 0";
        let sqlparser::ast::Statement::Query(query) = crate::bridge::first_statement(sql).unwrap()
        else {
            panic!("expected query");
        };
        let selection = selection(select(&query).unwrap()).unwrap();
        let bound = JoinPlan::bind_having(&sources, &selection).unwrap();
        assert!(bound
            .columns
            .iter()
            .any(|column| column.field == "tags" && column.pg_type == Type::JSONB));

        let inputs = inputs(&sources, &bound.columns);
        let mut plan = Plan::bind(&query, &inputs).unwrap();
        let row = bound
            .columns
            .iter()
            .map(|column| match (column.source, column.field) {
                (_, "_docID") => Value::Null,
                (0, "id") => json!("1"),
                (0, "tags") => json!(["alpha", "beta"]),
                (1, "owner") => json!("1"),
                other => panic!("unexpected bound column: {other:?}"),
            })
            .collect::<Vec<_>>();
        plan.push(&row).unwrap();

        let Response::Query(mut response) = plan.finish().unwrap() else {
            panic!("expected rows");
        };
        assert_eq!(response.row_schema()[0].name(), "tags");
        assert_eq!(*response.row_schema()[0].datatype(), Type::JSONB);
        let rows: Vec<pgwire::messages::data::DataRow> = response
            .data_rows()
            .try_collect()
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(rows.len(), 1);
        let tags = br#"["alpha","beta"]"#;
        let data = rows[0].data.as_ref();
        assert_eq!(&data[..4], &(tags.len() as i32).to_be_bytes());
        assert_eq!(&data[4..4 + tags.len()], tags);
        assert_eq!(&data[4 + tags.len()..], b"\0\0\0\x011");
    }
}
