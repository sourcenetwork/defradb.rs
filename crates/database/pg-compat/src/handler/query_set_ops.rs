use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::PgWireResult;
use rapidhash::RapidHashSet;
use tracing::debug;

use crate::bridge::{self, SetOp, SqlStatement};
use crate::encode;

use super::{pg_error, DefraQueryHandler};

impl DefraQueryHandler {
    async fn translate_set_arm(
        query: &sqlparser::ast::Query,
        collections: &dyn query::CollectionProvider,
    ) -> PgWireResult<(String, Option<std::sync::Arc<schema::CollectionVersion>>)> {
        let collection = match bridge::extract_table_from_set_expr(&query.body) {
            Some(name) => Some(Self::require_collection(collections, &name).await?),
            None => None,
        };
        let types = collection.as_deref().map(Self::field_types_for);
        match bridge::dml::translate_query(query, types.as_ref())
            .map_err(super::translation_error)?
        {
            SqlStatement::Query(graphql) => Ok((graphql, collection)),
            _ => Err(pg_error("0A000", "set operation requires SELECT".into())),
        }
    }

    pub(super) async fn handle_set_operation(
        &self,
        left_query: &sqlparser::ast::Query,
        right_query: &sqlparser::ast::Query,
        op: &SetOp,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        if bridge::join::involves_join(&left_query.body)
            || bridge::join::involves_join(&right_query.body)
        {
            return Err(super::translation_error(
                crate::error::PgCompatError::UnsupportedSetOperand,
            ));
        }
        let collections = self.session_collections(txn_id, caller)?;
        let (left_graphql, collection) =
            Self::translate_set_arm(left_query, collections.as_ref()).await?;
        let (right_graphql, _) = Self::translate_set_arm(right_query, collections.as_ref()).await?;
        debug!(left = %left_graphql, right = %right_graphql, "Executing set operation");

        // Execute both
        let left_response = self.execute_graphql(&left_graphql, txn_id, caller).await?;
        let right_response = self.execute_graphql(&right_graphql, txn_id, caller).await?;

        let left_table = super::extract_table_name_from_graphql(&left_graphql);
        let right_table = super::extract_table_name_from_graphql(&right_graphql);

        let left_docs = left_response
            .data
            .as_ref()
            .and_then(|d| d.get(&left_table))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let right_docs = right_response
            .data
            .as_ref()
            .and_then(|d| d.get(&right_table))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let left_fields_str = super::extract_fields_from_graphql(&left_graphql);
        let requested = encode::extract_requested_fields(&left_fields_str);

        // Apply set operation
        let result_docs = apply_set_op(&left_docs, &right_docs, op);

        match collection {
            Some(col) => encode::encode_response(&result_docs, &col, &requested),
            None => Ok(encode::encode_empty_response("SELECT 0")),
        }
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
        let collections = self.session_collections(txn_id, caller)?;
        let collection = Self::require_collection(collections.as_ref(), outer_table).await?;
        Self::require_collection(collections.as_ref(), inner_table).await?;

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

        self.handle_query_single(&outer_graphql, &collection, txn_id, caller)
            .await
    }
}

fn apply_set_op(
    left: &[serde_json::Value],
    right: &[serde_json::Value],
    op: &SetOp,
) -> Vec<serde_json::Value> {
    match op {
        SetOp::Union => {
            let mut result = left.to_vec();
            let mut seen: RapidHashSet<String> = left.iter().map(|v| v.to_string()).collect();
            for doc in right {
                let key = doc.to_string();
                if seen.insert(key) {
                    result.push(doc.clone());
                }
            }
            result
        }
        SetOp::UnionAll => {
            let mut result = left.to_vec();
            result.extend(right.iter().cloned());
            result
        }
        SetOp::Intersect => {
            let right_set: RapidHashSet<String> = right.iter().map(|v| v.to_string()).collect();
            left.iter()
                .filter(|doc| right_set.contains(&doc.to_string()))
                .cloned()
                .collect()
        }
        SetOp::Except => {
            let right_set: RapidHashSet<String> = right.iter().map(|v| v.to_string()).collect();
            left.iter()
                .filter(|doc| !right_set.contains(&doc.to_string()))
                .cloned()
                .collect()
        }
    }
}
