use std::collections::VecDeque;

use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::PgWireResult;
use query::QueryRequest;
use rapidhash::{RapidHashMap, RapidHashSet};
use serde_json::Value;

use crate::bridge::{DeleteSelector, MutationKind};
use crate::metadata::ForeignKeyInfo;

use super::{format_errors, pg_error, DefraQueryHandler};

pub(super) struct RootDelete {
    /// Dispatch snapshots only ON DELETE CASCADE edges, including those
    /// reached through descendants. Discovery uses that same set throughout.
    pub references: Vec<ForeignKeyInfo>,
    pub table_name: String,
    pub mutation_name: String,
    pub selector: DeleteSelector,
    pub returning: bool,
}

struct Predicate {
    table: String,
    selector: DeleteSelector,
}

impl Predicate {
    fn request(&self, operation: &str, name: &str, fields: &str) -> QueryRequest {
        let graphql = self
            .selector
            .operation(operation, &self.table, name, fields);
        let mut request = QueryRequest::new(graphql);
        request.variables = self.selector.variables();
        request
    }
}

/// Deduplicate individual typed keys across the walk, not whole `_in`
/// lists: two paths can overlap without supplying the same list.
#[derive(Default)]
struct CascadePlan<'a> {
    seen: RapidHashMap<(&'a str, &'a str), RapidHashSet<Value>>,
    pending: VecDeque<Predicate>,
}

impl<'a> CascadePlan<'a> {
    fn start(root: &'a Predicate) -> Self {
        let mut plan = Self::default();
        // An exact root comparison already covers these child keys. A
        // compound filter cannot be reduced to any one of its terms.
        if let DeleteSelector::Filter(Value::Object(filter)) = &root.selector {
            if filter.len() == 1 {
                for (column, condition) in filter {
                    if let Some(value) = condition.get("_eq") {
                        plan.seen
                            .entry((&root.table, column))
                            .or_default()
                            .insert(value.clone());
                    } else if let Some(Value::Array(values)) = condition.get("_in") {
                        plan.seen
                            .entry((&root.table, column))
                            .or_default()
                            .extend(values.iter().cloned());
                    }
                }
            }
        }
        plan
    }

    fn schedule(&mut self, fk: &'a ForeignKeyInfo, rows: &[Value]) -> PgWireResult<()> {
        let seen = self
            .seen
            .entry((&fk.from_table, &fk.from_column))
            .or_default();
        let mut keys = Vec::new();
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
                _ if seen.contains(key) => continue,
                _ => {
                    seen.insert(key.clone());
                    keys.push(key.clone());
                }
            }
        }
        if !keys.is_empty() {
            let mut filter = Value::Null;
            filter[&fk.from_column]["_in"] = Value::Array(keys);
            self.pending.push_back(Predicate {
                table: fk.from_table.clone(),
                selector: DeleteSelector::Filter(filter),
            });
        }
        Ok(())
    }

    fn follow_rows(
        &mut self,
        children: impl IntoIterator<Item = &'a ForeignKeyInfo>,
        rows: &[Value],
    ) -> PgWireResult<()> {
        for fk in children {
            self.schedule(fk, rows)?;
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
        let parent = Predicate {
            table: root.table_name,
            selector: root.selector,
        };
        let mut plan = CascadePlan::start(&parent);
        self.cascade_children(&root.references, &parent, &mut plan, txn_id, caller)
            .await?;

        // Retain each discovery filter for deletion in the same order.
        let mut order = Vec::new();
        while let Some(child) = plan.pending.pop_front() {
            self.cascade_children(&root.references, &child, &mut plan, txn_id, caller)
                .await?;
            order.push(child);
        }
        drop(plan);

        // Delete the requested rows first to preserve count and RETURNING.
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
        for child in order {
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

    async fn cascade_children<'a>(
        &self,
        references: &'a [ForeignKeyInfo],
        parent: &Predicate,
        plan: &mut CascadePlan<'a>,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        let children = references.iter().filter(|fk| fk.to_table == parent.table);
        let mut fields: Vec<_> = children.clone().map(|fk| fk.to_column.as_str()).collect();
        if fields.is_empty() {
            return Ok(());
        }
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
    use serde_json::json;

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
            .pending
            .iter()
            .map(|p| p.selector.variables().unwrap())
            .collect();
        assert_eq!(
            bindings,
            [json!({"filter": {"branch": {"_in": [12, 13, "12", 3.75, false]}}})]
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
        let root = Predicate {
            table: "Branch".into(),
            selector: DeleteSelector::Filter(json!({"a": {"_in": ["root", "old"]}})),
        };
        let edge = |column: &str| ForeignKeyInfo {
            constraint_name: "branch".into(),
            from_table: "Branch".into(),
            from_column: column.into(),
            to_table: "Branch".into(),
            to_column: "key".into(),
            on_delete_cascade: true,
        };
        let left = edge("a");
        let right = edge("b");
        let first = [json!({"key":"root"}), json!({"key":"shared"})];
        // Only an exact single-column root covers every row with that key.
        // Do not infer coverage by extracting comparisons from a compound root.
        for (filter, expected) in [
            (json!({"a":{"_eq":"root"}}), json!(["shared"])),
            (
                json!({"_or":[{"a":{"_eq":"root"}},{"b":{"_eq":"other"}}]}),
                json!(["root", "shared"]),
            ),
            (
                json!({"_and":[{"a":{"_eq":"root"}},{"b":{"_eq":"other"}}]}),
                json!(["root", "shared"]),
            ),
            (
                json!({"_not":{"a":{"_eq":"root"}}}),
                json!(["root", "shared"]),
            ),
        ] {
            let selection = Predicate {
                table: "Branch".into(),
                selector: DeleteSelector::Filter(filter),
            };
            let mut plan = CascadePlan::start(&selection);
            plan.schedule(&left, &first).unwrap();
            assert_eq!(
                plan.pending[0].selector,
                DeleteSelector::Filter(json!({"a":{"_in":expected}}))
            );
        }
        let mut plan = CascadePlan::start(&root);
        plan.schedule(&left, &first).unwrap();
        plan.schedule(&right, &first).unwrap();
        plan.schedule(&left, &[json!({"key":"shared"}), json!({"key":"other"})])
            .unwrap();
        plan.schedule(&right, &first).unwrap();
        let filters: Vec<_> = plan
            .pending
            .iter()
            .map(|p| p.selector.variables().unwrap())
            .collect();
        assert_eq!(
            filters,
            [
                json!({"filter":{"a":{"_in":["shared"]}}}),
                json!({"filter":{"b":{"_in":["root","shared"]}}}),
                json!({"filter":{"a":{"_in":["other"]}}}),
            ]
        );
    }
}
