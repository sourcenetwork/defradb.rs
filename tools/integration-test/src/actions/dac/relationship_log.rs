use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `dac.bumpCollection` op: the owner of a collection with a policy moves
/// it to a later revision of its policy, or to the current one. In process
/// the acting identity signs with its own key when the node signs; otherwise,
/// and over HTTP, the node signs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BumpCollection {
    pub collection: String,
    /// The revision it moves to; the policy's current one when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn bumped(info: acp::CollectionBumpInfo) -> Value {
    serde_json::to_value(info).unwrap_or(Value::Null)
}

impl Op for BumpCollection {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        let node = self.common.node();
        state
            .block_on(
                state
                    .scope_on(node, None, identity, None)
                    .scoped(&*state.node_on(node)?)
                    .bump_collection(&self.collection, self.revision.as_ref().map(Text::as_str)),
            )
            .map(bumped)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for BumpCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for BumpCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let collection = action.collection.clone();
            let revision = action.revision.as_ref().map(|r| r.as_str().to_owned());
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .acp_bump_collection(&collection, revision.as_deref())
                        .await
                })?
                .map(bumped)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for BumpCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let revision = action.revision.as_ref().map(|r| r.as_str().to_owned());
            let mut args = vec!["acp", "document", "bump", "-c", action.collection.as_str()];
            if let Some(revision) = &revision {
                args.extend(["--revision", revision.as_str()]);
            }
            let identity = action.common.acting_identity(Self::name(), state)?;
            let printed = state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            serde_json::from_value(printed)
                .map(bumped)
                .map_err(|e| Failure::operation(format!("the CLI printed no bump: {e}")))
        });
    }
}

/// The `dac.relationshipOperations` op: every operation of a policy's
/// relationship log the node holds, as `{"operations": [...]}`, in CID order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetRelationshipOperations {
    #[serde(rename = "policyID")]
    pub policy_id: Text,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn operations(list: Vec<acp::RelationshipOperationInfo>) -> Value {
    json!({ "operations": list })
}

impl Op for GetRelationshipOperations {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&*state.node_on(self.common.node())?)
                    .relationship_operations(self.policy_id.as_str()),
            )
            .map(operations)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for GetRelationshipOperations {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for GetRelationshipOperations {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let policy_id = action.policy_id.as_str().to_owned();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.acp_relationship_operations(&policy_id).await
                })?
                .map(operations)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for GetRelationshipOperations {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let policy_id = action.policy_id.as_str().to_owned();
            let args = [
                "acp",
                "document",
                "operations",
                "--policyID",
                policy_id.as_str(),
            ];
            let identity = action.common.acting_identity(Self::name(), state)?;
            let printed = state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            serde_json::from_value(printed)
                .map(operations)
                .map_err(|e| Failure::operation(format!("the CLI printed no operations: {e}")))
        });
    }
}

/// The `dac.finalizeDocument` op: the acting identity stamps a document of a
/// collection with a policy, writing an empty block on its heads. Answers
/// `{"CID": <cid>}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalizeDocument {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: Text,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for FinalizeDocument {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        let node = self.common.node();
        state
            .block_on(
                state
                    .scope_on(node, None, identity, None)
                    .scoped(&*state.node_on(node)?)
                    .finalize_document(&self.collection, self.doc_id.as_str()),
            )
            .map(|cid| json!({ "CID": cid }))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for FinalizeDocument {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for FinalizeDocument {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let (collection, doc_id) =
                (action.collection.clone(), action.doc_id.as_str().to_owned());
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.acp_finalize_document(&collection, &doc_id).await
                })?
                .map(|cid| json!({ "CID": cid }))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for FinalizeDocument {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let doc_id = action.doc_id.as_str().to_owned();
            let args = [
                "acp",
                "document",
                "finalize",
                "-c",
                action.collection.as_str(),
                "--docID",
                doc_id.as_str(),
            ];
            let identity = action.common.acting_identity(Self::name(), state)?;
            let printed = state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            Ok(printed)
        });
    }
}

/// The `dac.awaitJudgements` op: waits until the documents a revocation or a
/// bump owed a new judgement are judged again, and the stamps owed by a node
/// that stamps automatically are written. A node out of process is given a
/// moment instead.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwaitJudgements {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AwaitJudgements {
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
        match state.node_on(self.common.node()) {
            Ok(node) => {
                let db = node.database().clone();
                state
                    .block_on(async move {
                        db.drain_document_judgements().await?;
                        db.drain_auto_stamps().await
                    })
                    .map_err(|e| Failure::operation(e.to_string()))?;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
        Ok(json!({}))
    }
}

impl Action for AwaitJudgements {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for AwaitJudgements {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for AwaitJudgements {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// In process only: how many blocks a node received from its peers and held
/// back until the policy records, operations or create they depend on
/// arrived, as `{"held": n}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserveAccessWaits {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ObserveAccessWaits {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let node = state.node_on(self.common.node())?;
        Ok(json!({ "held": node.database().access_waits() }))
    }
}

impl Action for ObserveAccessWaits {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// In process only: the blocks a node holds of a document under a policy,
/// each as `{"CID", "state", "stamp"}` in CID order (`state` is `valid`,
/// `void`, `refused` or `waiting`), how many are refused, and the DIDs
/// holding `read`, `share` and `decrypt` on it in the node's log, and
/// whether the node shows its copy as frozen, as `{"blocks": [...],
/// "refused": n, "holders": {"read", "share", "decrypt"}, "frozen": bool}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserveDocumentBlocks {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: Text,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ObserveDocumentBlocks {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let db = state.node_on(self.common.node())?.database().clone();
        let policy = db
            .get_collection(&self.collection)
            .map_err(|e| Failure::operation(e.to_string()))?
            .and_then(|collection| collection.schema().policy.clone())
            .ok_or_else(|| {
                Failure::operation(format!("collection {} has no policy", self.collection))
            })?;
        let doc_id = self.doc_id.as_str().to_owned();
        let explained = state
            .block_on(async move { db.explain_document(&policy.id, &doc_id).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        let mut blocks: Vec<Value> = explained
            .blocks
            .iter()
            .map(|block| json!({ "CID": block.cid, "state": block.state, "stamp": block.stamp }))
            .collect();
        blocks.sort_by_key(|block| block["CID"].to_string());
        let refused = explained
            .blocks
            .iter()
            .filter(|block| block.state == "refused")
            .count();
        let holders = &explained.holders;
        Ok(json!({
            "blocks": blocks,
            "refused": refused,
            "holders": {
                "read": holders.read,
                "share": holders.share,
                "decrypt": holders.decrypt,
            },
            "frozen": explained.frozen,
        }))
    }
}

impl Action for ObserveDocumentBlocks {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
