use std::sync::Arc;

use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::PgWireResult;
use query::QueryRequest;
use rapidhash::RapidHashSet;
use serde_json::{json, Value};

use crate::bridge::{DeleteSelector, MutationKind};
use crate::metadata::{DdlMetadata, ForeignKeyInfo};

use super::{format_errors, pg_error, DefraQueryHandler};

pub(super) struct RootDelete {
    pub references: Vec<ForeignKeyInfo>,
    pub table_name: String,
    pub mutation_name: String,
    pub selector: DeleteSelector,
    pub returning: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Predicate {
    table: String,
    selector: DeleteSelector,
}

impl Predicate {
    fn child(table: &str, column: &str, key: &Value) -> Self {
        Self {
            table: table.to_owned(),
            selector: DeleteSelector::Filter(json!({(column): {"_eq": key}})),
        }
    }

    fn request(&self, operation: &str, name: &str, fields: &str) -> QueryRequest {
        let graphql = self
            .selector
            .operation(operation, &self.table, name, fields);
        let mut request = QueryRequest::new(graphql);
        request.variables = self.selector.variables();
        request
    }
}

/// The queue and visit set share a single copy of each typed filter.
/// Different keys in the same table remain distinct.
#[derive(Default)]
struct CascadePlan {
    seen: RapidHashSet<Arc<Predicate>>,
    order: Vec<Arc<Predicate>>,
}

impl CascadePlan {
    fn schedule(&mut self, predicate: Predicate) {
        let predicate = Arc::new(predicate);
        if self.seen.insert(predicate.clone()) {
            self.order.push(predicate);
        }
    }

    fn follow_rows<'a>(
        &mut self,
        children: impl IntoIterator<Item = &'a ForeignKeyInfo>,
        rows: &[Value],
    ) -> PgWireResult<()> {
        for fk in children {
            for key in rows.iter().filter_map(|row| row.get(&fk.to_column)) {
                match key {
                    Value::Null => continue,
                    Value::Object(_) | Value::Array(_) => {
                        return Err(pg_error(
                            "0A000",
                            format!(
                                "ON DELETE CASCADE requires a scalar key in {}.{}",
                                fk.to_table, fk.to_column
                            ),
                        ));
                    }
                    _ => self.schedule(Predicate::child(&fk.from_table, &fk.from_column, key)),
                }
            }
        }
        Ok(())
    }
}

impl DefraQueryHandler {
    pub(super) async fn handle_delete_with_cascade(
        &self,
        graphql: &str,
        root: RootDelete,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        if let Some(id) = txn_id {
            return self.delete_tree(graphql, root, id, caller).await;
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
        let result = self.delete_tree(graphql, root, id, caller).await;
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
        root: RootDelete,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let mut plan = CascadePlan::default();
        let metadata = DdlMetadata {
            foreign_keys: root.references,
            ..Default::default()
        };
        let parent = Arc::new(Predicate {
            table: root.table_name,
            selector: root.selector,
        });
        plan.seen.insert(parent.clone());
        self.cascade_children(&metadata, &parent, &mut plan, txn_id, caller)
            .await?;

        // Discover descendants before removing any parent whose referenced
        // column we may still need to read. The vector doubles as a queue.
        let mut cursor = 0;
        while let Some(parent) = plan.order.get(cursor).cloned() {
            self.cascade_children(&metadata, &parent, &mut plan, txn_id, caller)
                .await?;
            cursor += 1;
        }
        drop(plan.seen);

        // A cycle can reach the original row through another column. Delete
        // the requested rows first so the caller keeps their count and data.
        let parent = Arc::unwrap_or_clone(parent);
        let response = self
            .handle_mutation_single(
                graphql,
                &parent.table,
                &root.mutation_name,
                MutationKind::Delete {
                    selector: parent.selector,
                    returning: root.returning,
                },
                Some(txn_id),
                caller,
            )
            .await?;
        for child in plan.order {
            let request = child.request("mutation", &format!("delete_{}", child.table), "_docID");
            let result = self.execute_request(request, Some(txn_id), caller).await?;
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
        metadata: &DdlMetadata,
        parent: &Predicate,
        plan: &mut CascadePlan,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        let children = metadata.cascade_children_of(&parent.table);
        if children.is_empty() {
            return Ok(());
        }
        let mut fields: Vec<_> = children.iter().map(|fk| fk.to_column.as_str()).collect();
        fields.sort_unstable();
        fields.dedup();
        let request = parent.request("query", &parent.table, &fields.join(" "));
        let result = self.execute_request(request, Some(txn_id), caller).await?;
        if result.has_errors() {
            return Err(pg_error("XX000", format_errors(&result.errors)));
        }
        // A filter literal is not evidence of a matching parent. Only rows
        // from this snapshot may supply the next set of keys.
        if let Some(Value::Array(rows)) = result.data.as_ref().and_then(|d| d.get(&parent.table)) {
            plan.follow_rows(children, rows)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.cascade.parents")]
    fn every_distinct_non_null_parent_key_is_followed() {
        let keys = [ForeignKeyInfo {
            constraint_name: "branch".into(),
            from_table: "Staff".into(),
            from_column: "branch".into(),
            to_table: "Stores".into(),
            to_column: "code".into(),
            on_delete_cascade: true,
        }];
        let mut plan = CascadePlan::default();
        let rows = json!([
            {"code": 12}, {"code": null}, {"code": 13}, {"code": 12}, {"code": "12"},
            {"code": 3.75}, {"code": false}
        ]);
        plan.follow_rows(&keys, rows.as_array().unwrap()).unwrap();
        let bindings: Vec<_> = plan
            .order
            .iter()
            .map(|p| p.selector.variables().unwrap())
            .collect();
        assert_eq!(
            bindings,
            [
                json!({"filter": {"branch": {"_eq": 12}}}),
                json!({"filter": {"branch": {"_eq": 13}}}),
                json!({"filter": {"branch": {"_eq": "12"}}}),
                json!({"filter": {"branch": {"_eq": 3.75}}}),
                json!({"filter": {"branch": {"_eq": false}}}),
            ]
        );
        for value in [json!([12]), json!({"code": 12})] {
            let Err(pgwire::error::PgWireError::UserError(error)) =
                plan.follow_rows(&keys, &[json!({"code": value})])
            else {
                panic!("expected a non-scalar key to stop discovery");
            };
            assert_eq!(error.code, "0A000");
            assert_eq!(
                error.message,
                "ON DELETE CASCADE requires a scalar key in Stores.code"
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
    fn shared_predicates_run_once_but_distinct_keys_survive() {
        let edge =
            |table: &str, column: &str, value: &str| Predicate::child(table, column, &value.into());
        let root = || edge("Trunk", "name", "gone");
        let left = || edge("Branch", "a", "gone");
        let right = || edge("Branch", "b", "gone");
        let shared = || edge("Leaf", "parent", "shared");
        let other = || edge("Leaf", "parent", "other");
        let mut plan = CascadePlan::default();
        plan.schedule(root());
        plan.schedule(left());
        plan.schedule(right());
        // Left leads back to the root and on to the shared leaf.
        plan.schedule(root());
        plan.schedule(shared());
        // Right reaches the same leaf and a distinct key in the same column.
        plan.schedule(shared());
        plan.schedule(other());
        assert!(plan.order.iter().map(Arc::as_ref).eq([
            &root(),
            &left(),
            &right(),
            &shared(),
            &other()
        ]));
    }
}
