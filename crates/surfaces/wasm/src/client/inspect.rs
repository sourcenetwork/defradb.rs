//! What a node holds, for an inspector: a document's blocks with their
//! verdicts and reasons, the blocks it holds back, a revision's text and
//! what a policy bundle carries.

use cid::Cid;
use serde_json::json;
use wasm_bindgen::prelude::*;

use super::acp_ops::db_error;
use super::DefraClient;
use crate::bindings::to_js_object;
use crate::error::{Result, WasmError};

#[wasm_bindgen]
impl DefraClient {
    /// Every block the node stores of `docId` in `collection`, each with its
    /// parents, pin, signer, verdict and the reason for it, then the blocks
    /// of it the node holds back: `{docID, exists, finalCreate, owner,
    /// holders, frozen, blocks, heldBack}`. `frozen` says the node's own
    /// identity does not hold `share` on a document whose create counts.
    #[wasm_bindgen(js_name = documentBlocks)]
    pub async fn document_blocks(&self, collection: &str, doc_id: &str) -> Result<JsValue> {
        let db = self.ensure_open()?;
        let found = db
            .get_collection(collection)
            .map_err(db_error)?
            .ok_or_else(|| {
                WasmError::InvalidArgument(format!("collection '{collection}' not found"))
            })?;
        let policy = db
            .effective_policy_for_version(found.schema())
            .map_err(db_error)?
            .ok_or_else(|| {
                WasmError::InvalidArgument(format!(
                    "collection '{collection}' has no document policy"
                ))
            })?;
        let explained = db
            .explain_document(&policy.id, doc_id)
            .await
            .map_err(db_error)?;
        let held: Vec<_> = self
            .merge()?
            .held_back()
            .await
            .into_iter()
            .filter(|held| held.doc_id == doc_id)
            .collect();
        let mut value = serde_json::to_value(explained)?;
        value["heldBack"] = serde_json::to_value(held)?;
        to_js_object(&value)
    }

    /// Every block the node holds back now, of any document, with what it
    /// awaits.
    #[wasm_bindgen(js_name = heldBackBlocks)]
    pub async fn held_back_blocks(&self) -> Result<JsValue> {
        self.ensure_open()?;
        to_js_object(&self.merge()?.held_back().await)
    }

    /// The text of revision `cid` of `policyId`, as its owner published it.
    #[wasm_bindgen(js_name = dacPolicyRevisionBody)]
    pub async fn dac_policy_revision_body(&self, policy_id: &str, cid: &str) -> Result<String> {
        let db = self.ensure_open()?;
        let wanted: Cid = cid
            .parse()
            .map_err(|e| WasmError::InvalidArgument(format!("{cid}: {e}")))?;
        let chain = db
            .policy_chain(policy_id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| WasmError::InvalidArgument(format!("policy {policy_id} is not held")))?;
        chain
            .revisions
            .get(&wanted)
            .map(|revision| revision.body.definition.clone())
            .ok_or_else(|| {
                WasmError::InvalidArgument(format!(
                    "revision {cid} of policy {policy_id} is not held"
                ))
            })
    }

    /// What an encoded policy bundle carries: `{PolicyID, Revisions,
    /// Versions, Operations, FirstBlocks, Heads}`, counts but the heads.
    #[wasm_bindgen(js_name = describePolicyBundle)]
    pub fn describe_policy_bundle(&self, bundle: Vec<u8>) -> Result<JsValue> {
        let bundle = db::access::exchange::PolicyBundle::decode(&bundle).map_err(db_error)?;
        to_js_object(&json!({
            "PolicyID": bundle.policy_id,
            "Revisions": bundle.revisions.len(),
            "Versions": bundle.versions.len(),
            "Operations": bundle.operations.len(),
            "FirstBlocks": bundle.first_blocks.len(),
            "Heads": bundle.heads.iter().map(ToString::to_string).collect::<Vec<_>>(),
        }))
    }
}
