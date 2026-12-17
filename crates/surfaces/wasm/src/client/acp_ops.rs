//! The document ACP operations of a node, under the names and in the shapes
//! the native node's HTTP routes give them.

use query::QueryExecutor;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

use super::DefraClient;
use crate::bindings::to_js_object;
use crate::error::{Result, WasmError};

#[wasm_bindgen]
impl DefraClient {
    /// Publish the YAML `policy` as this client's identity: `{PolicyID}`.
    #[wasm_bindgen(js_name = addDACPolicy)]
    pub async fn add_dac_policy(&self, policy: &str) -> Result<JsValue> {
        self.ensure_open()?;
        let policy_id = self
            .runner()?
            .add_dac_policy_as(&self.acting_context(), policy)
            .await
            .map_err(acp_error)?;
        self.persist_impl().await?;
        to_js_object(&json!({ "PolicyID": policy_id }))
    }

    /// Publish `policy` as a revision of `policyId` following `follows`, or
    /// the current revision: `{PolicyID, CID, Follows?, Owner, State}`.
    #[wasm_bindgen(js_name = publishDACPolicyRevision)]
    pub async fn publish_dac_policy_revision(
        &self,
        policy_id: &str,
        policy: &str,
        follows: Option<String>,
    ) -> Result<JsValue> {
        self.ensure_open()?;
        let revision = self
            .runner()?
            .publish_dac_policy_revision_as(
                &self.acting_context(),
                policy_id,
                follows.as_deref(),
                policy,
            )
            .await
            .map_err(acp_error)?;
        self.persist_impl().await?;
        to_js_object(&revision)
    }

    /// Every revision of `policyId` the node holds.
    #[wasm_bindgen(js_name = dacPolicyRevisions)]
    pub async fn dac_policy_revisions(&self, policy_id: &str) -> Result<JsValue> {
        self.ensure_open()?;
        let revisions = self
            .runner()?
            .dac_policy_revisions_as(&self.acting_context(), policy_id)
            .await
            .map_err(acp_error)?;
        to_js_object(&revisions)
    }

    /// Every operation of `policyId`'s log the node holds, judged now, then
    /// the ones it holds back until their causal past arrives, as `waiting`.
    #[wasm_bindgen(js_name = relationshipOperations)]
    pub async fn relationship_operations(&self, policy_id: &str) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let context = self.acting_context();
        let held = self
            .runner()?
            .relationship_operations_as(&context, policy_id)
            .await
            .map_err(acp_error)?;
        let waiting = db
            .waiting_relationship_operations_as(&context, policy_id)
            .await
            .map_err(db_error)?;
        let mut operations = serde_json::to_value(held)?
            .as_array()
            .cloned()
            .unwrap_or_default();
        for operation in waiting {
            let mut entry = serde_json::to_value(operation)?;
            if let Value::Object(fields) = &mut entry {
                fields.insert("State".into(), json!("waiting"));
                fields.insert("Final".into(), json!(false));
            }
            operations.push(entry);
        }
        to_js_object(&operations)
    }

    /// What `policyId`'s valid operations give now: `{Tuples, Owners}`.
    #[wasm_bindgen]
    pub async fn relationships(&self, policy_id: &str) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let view = db
            .relationship_view_as(&self.acting_context(), policy_id)
            .await
            .map_err(db_error)?;
        to_js_object(&view)
    }

    /// Give `targetActor` `relation` on `docId` as this client's identity:
    /// `{ExistedAlready}`.
    #[wasm_bindgen(js_name = addDACActorRelationship)]
    pub async fn add_dac_actor_relationship(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        target_actor: &str,
    ) -> Result<JsValue> {
        let existed = self
            .change_relationship(collection, doc_id, relation, target_actor, false)
            .await?;
        to_js_object(&json!({ "ExistedAlready": existed }))
    }

    /// Take `relation` on `docId` from `targetActor` as this client's
    /// identity: `{RecordFound}`.
    #[wasm_bindgen(js_name = deleteDACActorRelationship)]
    pub async fn delete_dac_actor_relationship(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        target_actor: &str,
    ) -> Result<JsValue> {
        let found = self
            .change_relationship(collection, doc_id, relation, target_actor, true)
            .await?;
        to_js_object(&json!({ "RecordFound": found }))
    }

    /// Bump `collection` to `revision` of its policy, or its current one:
    /// `{Collection, Version, Revision, Operation}`.
    #[wasm_bindgen(js_name = bumpCollection)]
    pub async fn bump_collection(
        &self,
        collection: &str,
        revision: Option<String>,
    ) -> Result<JsValue> {
        self.ensure_open()?;
        let bumped = self
            .runner()?
            .bump_collection_as(&self.acting_context(), collection, revision.as_deref())
            .await
            .map_err(acp_error)?;
        self.persist_impl().await?;
        to_js_object(&bumped)
    }

    /// Stamp `docId` of `collection` as this client's identity: `{CID}`.
    #[wasm_bindgen(js_name = finalizeDocument)]
    pub async fn finalize_document(&self, collection: &str, doc_id: &str) -> Result<JsValue> {
        self.ensure_open()?;
        let cid = self
            .runner()?
            .finalize_document_as(&self.acting_context(), collection, doc_id)
            .await
            .map_err(acp_error)?;
        self.persist_impl().await?;
        to_js_object(&json!({ "CID": cid }))
    }

    /// Whether the node stamps received data automatically.
    #[wasm_bindgen(js_name = autoFinalize)]
    pub fn auto_finalize(&self) -> Result<bool> {
        Ok(self.ensure_open()?.options().auto_finalize)
    }

    /// Resolves once the document judgements and automatic stamps the node
    /// owes are done.
    #[wasm_bindgen(js_name = awaitJudgements)]
    pub async fn await_judgements(&self) -> Result<()> {
        let db = self.ensure_open()?;
        db.drain_document_judgements()
            .await
            .map_err(judgement_error)?;
        db.drain_auto_stamps().await.map_err(judgement_error)?;
        Ok(())
    }

    /// `{held, waiting}`: how many received blocks the node has held back
    /// so far, and how many it holds back now.
    #[wasm_bindgen(js_name = accessWaits)]
    pub fn access_waits(&self) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let waiting = self
            .merge
            .as_ref()
            .map_or(0, |merge| merge.deferred_composites());
        to_js_object(&json!({ "held": db.access_waits(), "waiting": waiting }))
    }

    /// The node's DID, or `undefined` when it has no identity of its own.
    #[wasm_bindgen(js_name = nodeDID)]
    pub fn node_did(&self) -> Option<String> {
        self.node.as_ref().map(|node| node.key.did().to_owned())
    }
}

impl DefraClient {
    async fn change_relationship(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        target: &str,
        delete: bool,
    ) -> Result<bool> {
        self.ensure_open()?;
        let relationships = self
            .relationships
            .as_ref()
            .ok_or(WasmError::NotInitialized)?;
        let context = self.acting_context();
        let identity = context.identity().unwrap_or_default().to_owned();
        let relationship = db::DocRelationship {
            collection,
            doc_id,
            relation,
            target,
        };
        let changed = if delete {
            relationships
                .delete_as(&context, &identity, relationship)
                .await
        } else {
            relationships
                .add_as(&context, &identity, relationship)
                .await
        };
        let changed = changed.map_err(db_error)?;
        self.persist_impl().await?;
        Ok(changed)
    }
}

fn acp_error(source: query::QueryError) -> WasmError {
    WasmError::AcpOperation(Box::new(source))
}

pub(super) fn db_error(source: db::Error) -> WasmError {
    WasmError::Acp(Box::new(source))
}

fn judgement_error(source: db::access::documents::DocumentError) -> WasmError {
    WasmError::AcpDocument(Box::new(source))
}
