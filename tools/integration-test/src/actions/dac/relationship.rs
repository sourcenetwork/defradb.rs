//! What adding and deleting a document actor relationship share: the target
//! actor, the call each client makes, and the flag Go returns.

use std::future::Future;

use serde_json::{json, Value};

use crate::client_type::network_edge;
use crate::scenario::{Common, Failure};
use crate::test_case::State;

/// Whether the call adds or deletes the relationship.
#[derive(Clone, Copy)]
pub(super) enum Change {
    Add,
    Delete,
}

impl Change {
    /// The key Go's result has: `ExistedAlready` for an add, `RecordFound`
    /// for a delete.
    fn key(self) -> &'static str {
        match self {
            Self::Add => "existedAlready",
            Self::Delete => "recordFound",
        }
    }

    fn printed_key(self) -> &'static str {
        match self {
            Self::Add => "ExistedAlready",
            Self::Delete => "RecordFound",
        }
    }

    fn cli(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Delete => "delete",
        }
    }

    /// Go's flag as the HTTP API and the CLI print it.
    fn printed(&self, printed: &Value) -> Result<Value, Failure> {
        match printed.get(self.printed_key()).and_then(Value::as_bool) {
            Some(found) => Ok(json!({ self.key(): found })),
            None => Err(Failure::operation(format!(
                "no {} in {printed}",
                self.printed_key()
            ))),
        }
    }
}

/// One relationship change, with the target resolved.
pub(super) struct Relationship<'a> {
    pub change: Change,
    pub op: &'static str,
    pub common: &'a Common,
    pub collection: &'a str,
    pub doc_id: &'a str,
    pub relation: &'a str,
    pub target: String,
    pub txn: Option<usize>,
}

impl Relationship<'_> {
    fn txn(&self, state: &State) -> crate::Result<Option<String>> {
        self.txn
            .map(|index| {
                state
                    .txns
                    .get(index)
                    .map(|id| id.to_string())
                    .ok_or_else(|| Failure::operation(format!("no transaction {index}")))
            })
            .transpose()
    }

    pub fn in_process(&self, state: &State, race: bool) -> Result<Value, Failure> {
        let identity = self.common.acting_identity(self.op, state)?;
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as_on(self.common.node(), None, identity);
        state.block_on(replies(race, || async {
            let scoped = scope.scoped(&node);
            let (collection, doc_id, relation) = (self.collection, self.doc_id, self.relation);
            let found = match self.txn {
                Some(index) => {
                    let id = state
                        .txns
                        .get(index)
                        .ok_or_else(|| Failure::operation(format!("no transaction {index}")))?;
                    let scoped = scoped.with_transaction(id);
                    match self.change {
                        Change::Add => {
                            scoped
                                .add_dac_actor_relationship(
                                    collection,
                                    doc_id,
                                    relation,
                                    &self.target,
                                )
                                .await
                        }
                        Change::Delete => {
                            scoped
                                .delete_dac_actor_relationship(
                                    collection,
                                    doc_id,
                                    relation,
                                    &self.target,
                                )
                                .await
                        }
                    }
                }
                None => match self.change {
                    Change::Add => {
                        scoped
                            .add_dac_actor_relationship(collection, doc_id, relation, &self.target)
                            .await
                    }
                    Change::Delete => {
                        scoped
                            .delete_dac_actor_relationship(
                                collection,
                                doc_id,
                                relation,
                                &self.target,
                            )
                            .await
                    }
                },
            }
            .map_err(|e| Failure::operation(e.to_string()))?;
            Ok(json!({ self.change.key(): found }))
        }))
    }

    pub fn http(&self, state: &State, race: bool) -> Result<Value, Failure> {
        let identity = self.common.acting_identity(self.op, state)?;
        let change = self.change;
        let txn = self.txn(state)?;
        let (collection, doc_id) = (self.collection.to_owned(), self.doc_id.to_owned());
        let (relation, target) = (self.relation.to_owned(), self.target.clone());
        state.http_as(self.common.node(), identity, |client| async move {
            let client = if race {
                client
                    .with_fresh_connection_pool(&network_edge())
                    .map_err(|error| Failure::operation(error.to_string()))?
            } else {
                client
            };
            replies(race, || async {
                let printed = match change {
                    Change::Add => {
                        client
                            .acp_doc_relationship_add(
                                &collection,
                                &doc_id,
                                &relation,
                                &target,
                                txn.as_deref(),
                            )
                            .await
                    }
                    Change::Delete => {
                        client
                            .acp_doc_relationship_delete(
                                &collection,
                                &doc_id,
                                &relation,
                                &target,
                                txn.as_deref(),
                            )
                            .await
                    }
                }
                .map_err(|e| Failure::operation(e.to_string()))?;
                change.printed(&printed)
            })
            .await
        })?
    }

    pub fn cli(&self, state: &State) -> crate::Result<Value> {
        let identity = self.common.acting_identity(self.op, state)?;
        let txn = self.txn(state)?;
        let mut args = vec![
            "acp",
            "document",
            "relationship",
            self.change.cli(),
            "--collection",
            self.collection,
            "--docID",
            self.doc_id,
            "--relation",
            self.relation,
            "--actor",
            self.target.as_str(),
        ];
        if let Some(txn) = txn.as_deref() {
            args.extend(["--tx", txn]);
        }
        let printed = state
            .defra_client_as_harness(self.common.node(), None, identity, &args)
            .map_err(Failure::operation)?;
        self.change.printed(&printed)
    }

    /// Go's flag as the HTTP API and the CLI print it.
    fn printed(&self, printed: &Value) -> crate::Result<Value> {
        match printed
            .get(self.change.printed_key())
            .and_then(Value::as_bool)
        {
            Some(found) => Ok(json!({ self.change.key(): found })),
            None => Err(Failure::operation(format!(
                "no {} in {printed}",
                self.change.printed_key()
            ))),
        }
    }
}

async fn replies<F, Fut>(race: bool, call: F) -> Result<Value, Failure>
where
    F: RelationshipCall<Fut>,
    Fut: Future<Output = Result<Value, Failure>>,
{
    if race {
        let (first, second) = futures::join!(call(), call());
        Ok(json!([first?, second?]))
    } else {
        call().await
    }
}

/// One relationship call [`replies`] makes, once or twice at the same time.
trait RelationshipCall<Fut>: Fn() -> Fut {}

impl<CallbackImplementation, Fut> RelationshipCall<Fut> for CallbackImplementation where
    CallbackImplementation: Fn() -> Fut + ?Sized
{
}
