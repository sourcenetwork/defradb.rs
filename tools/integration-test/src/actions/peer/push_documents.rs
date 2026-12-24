use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::actions::peer::support::failed;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Sends the documents `doc_ids` of `collection` to the node `target` with
/// the embedded node's `push_documents_to_peer`, which succeeds only when the
/// target acknowledged every one of them. In process only: no HTTP route or
/// CLI command makes this call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushDocuments {
    pub target: String,
    pub collection: String,
    #[serde(rename = "docIDs")]
    pub doc_ids: Vec<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PushDocuments {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        self.common.plain(Self::name())?;
        let sender = state.node_on(self.common.node())?;
        let target = state.node_on(&self.target)?;
        let docs: Vec<defra_p2p_adapter::P2pDocumentRequest> = self
            .doc_ids
            .iter()
            .map(|id| defra_p2p_adapter::P2pDocumentRequest {
                collection: self.collection.clone(),
                doc_id: id.as_str().to_owned(),
            })
            .collect();
        state.block_on(async {
            let no_p2p = |node: &str| Failure::operation(format!("node {node} runs no P2P"));
            let peer = target
                .p2p()
                .ok_or_else(|| no_p2p(&self.target))?
                .local_peer_id()
                .await
                .map_err(failed)?;
            sender
                .p2p()
                .ok_or_else(|| no_p2p(self.common.node()))?
                .push_documents_to_peer(&peer, docs)
                .await
                .map_err(failed)?;
            Ok(json!({}))
        })
    }
}

impl Action for PushDocuments {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
