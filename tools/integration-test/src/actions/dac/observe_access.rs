use crate::scenario::{identity, Common, Failure, Op, Text};
use crate::test_case::State;
use acp::DocumentPermission;
use defra_node::{DocumentAccessDecision, DocumentAccessMode, NodePermission};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserveDocumentAccess {
    pub collection: String,
    pub doc_ids: Vec<Text>,
    pub actor_seed: u64,
    pub local_authority: bool,
    pub delegated_read: bool,
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ObserveDocumentAccess {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let node = state.node_on(self.common.node())?;
        let actor = ::identity::Did::new(identity::did(self.actor_seed))
            .map_err(|error| Failure::operation(error.to_string()))?;
        let ids: Vec<_> = self
            .doc_ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let mode = if self.delegated_read {
            DocumentAccessMode::DelegatedRead
        } else if self.local_authority {
            DocumentAccessMode::AuthoritativeDocument {
                permission: DocumentPermission::Read,
                node_permission: NodePermission::DocumentRead,
            }
        } else {
            DocumentAccessMode::Document {
                permission: DocumentPermission::Read,
                node_permission: NodePermission::DocumentRead,
            }
        };
        state.block_on(async {
            let txn = node
                .new_txn(true)
                .await
                .map_err(|error| Failure::operation(error.to_string()))?;
            let result = txn
                .observe_document_access(&self.collection, &ids, actor, mode)
                .await;
            txn.discard()
                .await
                .map_err(|error| Failure::operation(error.to_string()))?;
            let decisions = result.map_err(|error| Failure::operation(error.to_string()))?;
            Ok(json!(decisions
                .into_iter()
                .map(|decision| match decision {
                    DocumentAccessDecision::Visible => "Visible",
                    DocumentAccessDecision::Denied => "Denied",
                    DocumentAccessDecision::NotFound => "NotFound",
                    DocumentAccessDecision::Unknown => "Unknown",
                })
                .collect::<Vec<_>>()))
        })
    }
}

impl Action for ObserveDocumentAccess {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
