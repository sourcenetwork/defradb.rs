use crate::scenario::identity::signing_config;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use db::block::builder::{ClientCreateSignatures, ClientDeleteSignatures, ClientUpdateSignatures};
use db::stream::signing::{update, SignedGraph};
use defra_node::{QueryRequest, QueryResponse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::support::failed;

/// One write the calling node signs itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignedWrite {
    /// Creates a document from its fields.
    Create(Value),
    /// Updates the document with the fields.
    Update {
        doc_id: Text,
        fields: Value,
    },
    Delete {
        doc_id: Text,
    },
}

/// Writes to `collection` on `target` over P2P, from this node, signed with an
/// Ed25519 key of its own over the blocks the target asks it to sign. The key
/// is the client identity's unless `key_seed` names another, and the result
/// is the answer's data; a create answers its `docID` beside the
/// `precomputedDocID` the graph named before anything was sent. Like
/// [`CallPeer`](super::CallPeer) it takes the transaction `txn` names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignOnPeer {
    pub target: String,
    pub collection: String,
    pub write: SignedWrite,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Default for SignOnPeer {
    fn default() -> Self {
        Self {
            target: String::new(),
            collection: String::new(),
            write: SignedWrite::Create(Value::Null),
            txn: None,
            key_seed: None,
            expected_data: Value::Null,
            expected_error: None,
            common: Common::default(),
        }
    }
}

impl SignOnPeer {
    /// What the write's own answer holds, or its first error.
    fn answered(response: QueryResponse) -> crate::Result<Value> {
        match response.errors.first() {
            Some(error) => Err(Failure::coded(error.message.clone(), error.code())),
            None => Ok(response.data.unwrap_or_default()),
        }
    }
}

impl Op for SignOnPeer {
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
        let name = Self::name();
        let client = super::call::peer_client(state, &self.common, name, &self.target, None)?;
        let seed = match self.key_seed {
            Some(seed) => seed,
            None => self
                .common
                .client_identity(name)?
                .ok_or_else(|| Failure::operation("signing needs a key: name a seed".into()))?,
        };
        let signing = signing_config(seed);
        let node = state
            .node(&self.target)?
            .embedded()
            .cloned()
            .ok_or_else(|| {
                Failure::operation(format!("node {} is not a Rust node", self.target))
            })?;
        let schema = node
            .get_collection(&self.collection)
            .map_err(failed)?
            .ok_or_else(|| Failure::operation(format!("no collection {}", self.collection)))?;
        let txn = match self.txn {
            Some(index) => Some(
                state
                    .txns
                    .get(index)
                    .ok_or_else(|| Failure::operation(format!("no transaction {index}")))?,
            ),
            None => None,
        };
        let crdts = crdt::Crdts::default();
        let collection = &self.collection;
        let snapshot = |doc_id: &str| -> crate::Result<_> {
            let history = update::history_request(doc_id);
            let response = state
                .block_on(client.execute(history, txn))
                .map_err(failed)?;
            update::snapshot_from_response(&schema, doc_id, &response).map_err(failed)
        };
        match &self.write {
            SignedWrite::Create(fields) => {
                let mut graph =
                    ClientCreateSignatures::from_input(&crdts, &schema, fields, &signing)
                        .map_err(failed)?;
                let precomputed = graph.doc_id().to_owned();
                let request = QueryRequest::new(format!(
                    "mutation($input: [{collection}MutationInputArg!]) {{ add_{collection}(input: $input) {{ _docID }} }}"
                ))
                .with_variables(json!({ "input": fields }));
                let data = self.signed(state, &client, txn, request, &mut graph)?;
                let committed = data[format!("add_{collection}")][0]["_docID"].clone();
                Ok(json!({ "docID": committed, "precomputedDocID": precomputed }))
            }
            SignedWrite::Update { doc_id, fields } => {
                let doc_id = doc_id.as_str();
                let mut graph = ClientUpdateSignatures::from_input(
                    &crdts,
                    &schema,
                    doc_id,
                    fields,
                    &snapshot(doc_id)?,
                    &signing,
                )
                .map_err(failed)?;
                let request = QueryRequest::new(format!(
                    "mutation($id: [ID!], $input: {collection}MutationInputArg!) {{ update_{collection}(docID: $id, input: $input) {{ _docID }} }}"
                ))
                .with_variables(json!({ "id": doc_id, "input": fields }));
                self.signed(state, &client, txn, request, &mut graph)
            }
            SignedWrite::Delete { doc_id } => {
                let doc_id = doc_id.as_str();
                let mut graph = ClientDeleteSignatures::from_snapshot(
                    &schema,
                    doc_id,
                    &snapshot(doc_id)?,
                    &signing,
                )
                .map_err(failed)?;
                let request = QueryRequest::new(format!(
                    "mutation($id: ID!) {{ delete_{collection}(docIDs: [$id]) {{ _docID }} }}"
                ))
                .with_variables(json!({ "id": doc_id }));
                self.signed(state, &client, txn, request, &mut graph)
            }
        }
    }
}

impl SignOnPeer {
    fn signed<G>(
        &self,
        state: &State,
        client: &defra_p2p_adapter::rpc::RpcClient,
        txn: Option<defra_core::TxnId>,
        request: QueryRequest,
        graph: &mut G,
    ) -> crate::Result<Value>
    where
        G: SignedGraph,
    {
        let response = state
            .block_on(client.client_sign(request, txn, graph))
            .map_err(failed)?;
        Self::answered(response)
    }
}

impl Action for SignOnPeer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
