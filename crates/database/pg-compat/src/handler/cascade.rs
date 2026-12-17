use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::PgWireResult;
use rapidhash::RapidHashSet;
use tracing::debug;

use crate::bridge::MutationKind;

use super::{format_errors, pg_error, DefraQueryHandler};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Predicate {
    table: String,
    arguments: String,
}

impl Predicate {
    fn child(table: &str, column: &str, key: &serde_json::Value) -> Self {
        // JSON scalar literals already have GraphQL's quoting and escapes.
        Self {
            table: table.to_owned(),
            arguments: format!("(filter: {{{column}: {{_eq: {key}}}}})"),
        }
    }
}

/// One statement owns the traversal. A self-reference or a second path to
/// the same predicate must not schedule another visit. Different keys in
/// the same table remain distinct.
#[derive(Default)]
struct CascadePlan {
    seen: RapidHashSet<Predicate>,
    order: Vec<Predicate>,
}

impl CascadePlan {
    fn schedule(&mut self, predicate: Predicate) {
        if self.seen.insert(predicate.clone()) {
            self.order.push(predicate);
        }
    }
}

impl DefraQueryHandler {
    pub(super) async fn handle_delete_with_cascade(
        &self,
        graphql: &str,
        table_name: String,
        mutation_name: &str,
        arguments: String,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let root = Predicate {
            table: table_name,
            arguments,
        };
        if let Some(id) = txn_id {
            return self
                .delete_tree(graphql, root, mutation_name, id, caller)
                .await;
        }

        // Keep the discovery reads and the root predicate on the same
        // snapshot. A later commit must not widen the set of deleted parents.
        let context = identity::auth::request_context(
            caller.map(|c| &c.did),
            None,
            caller.map(|c| c.expires_at),
        );
        let guard = query::TransactionGuard::begin_as(self.executor.as_ref(), context, false)
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        let id = guard.handle().expect("unfinalized cascade").as_str();
        let result = self
            .delete_tree(graphql, root, mutation_name, id, caller)
            .await;
        if result.is_ok() {
            guard
                .commit()
                .await
                .map_err(|e| pg_error("XX000", e.to_string()))?;
        } else if let Err(error) = guard.discard().await {
            tracing::warn!(%error, "Failed to discard cascading delete");
        }
        result
    }

    async fn delete_tree(
        &self,
        graphql: &str,
        root: Predicate,
        mutation_name: &str,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let mut plan = CascadePlan::default();
        plan.schedule(root);

        // Discover descendants before removing any parent whose referenced
        // column we may still need to read. The vector doubles as a queue.
        let mut cursor = 0;
        while cursor < plan.order.len() {
            let children = self
                .cascade_children(&plan.order[cursor], txn_id, caller)
                .await?;
            for child in children {
                plan.schedule(child);
            }
            cursor += 1;
        }

        // A cycle can reach the original row through another column. Delete
        // the requested rows first so the caller keeps their count and data.
        let mut deletes = plan.order.into_iter();
        let root = deletes.next().expect("the root is scheduled first");
        let response = self
            .handle_mutation_single(
                graphql,
                &root.table,
                mutation_name,
                MutationKind::Delete {
                    arguments: root.arguments,
                },
                Some(txn_id),
                caller,
            )
            .await?;
        for child in deletes {
            let child_gql = format!(
                "mutation {{ delete_{}{} {{ _docID }} }}",
                child.table, child.arguments
            );
            debug!(child_gql, "CASCADE delete child");
            let result = self
                .execute_graphql(&child_gql, Some(txn_id), caller)
                .await?;
            if result.has_errors() {
                return Err(pg_error(
                    "XX000",
                    format!(
                        "CASCADE delete on {} failed after the root DELETE succeeded: {}",
                        child.table,
                        format_errors(&result.errors)
                    ),
                ));
            }
        }
        Ok(response)
    }

    async fn cascade_children(
        &self,
        parent: &Predicate,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Predicate>> {
        let children = self.ddl_metadata.peek(|meta| {
            meta.cascade_children_of(&parent.table)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        });
        let mut predicates = Vec::with_capacity(children.len());
        if children.is_empty() {
            return Ok(predicates);
        }
        // Overlapping paths can see the same first row. Follow every matched
        // key, never the filter literal itself: it may match no parent.
        let mut fields: Vec<_> = children.iter().map(|fk| fk.to_column.as_str()).collect();
        fields.sort_unstable();
        fields.dedup();
        let query = format!(
            "query {{ {}{} {{ {} }} }}",
            parent.table,
            parent.arguments,
            fields.join(" ")
        );
        let result = self.execute_graphql(&query, Some(txn_id), caller).await?;
        if result.has_errors() {
            return Err(pg_error("XX000", format_errors(&result.errors)));
        }
        if let Some(rows) = result
            .data
            .as_ref()
            .and_then(|data| data.get(&parent.table))
            .and_then(|rows| rows.as_array())
        {
            for fk in children {
                for key in rows.iter().filter_map(|row| row.get(&fk.to_column)) {
                    if !key.is_null() {
                        predicates.push(Predicate::child(&fk.from_table, &fk.from_column, key));
                    }
                }
            }
        }
        Ok(predicates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
    fn shared_predicates_run_once_but_distinct_keys_survive() {
        let edge =
            |table: &str, column: &str, value: &str| Predicate::child(table, column, &value.into());
        let root = edge("Trunk", "name", "gone");
        let left = edge("Branch", "a", "gone");
        let right = edge("Branch", "b", "gone");
        let shared = edge("Leaf", "parent", "shared");
        let other = edge("Leaf", "parent", "other");
        let mut plan = CascadePlan::default();
        plan.schedule(root.clone());
        plan.schedule(left.clone());
        plan.schedule(right.clone());
        // Left leads back to the root and on to the shared leaf.
        plan.schedule(root.clone());
        plan.schedule(shared.clone());
        // Right reaches the same leaf and a distinct key in the same column.
        plan.schedule(shared.clone());
        plan.schedule(other.clone());
        assert_eq!(plan.order, [root, left, right, shared, other]);
    }
}
