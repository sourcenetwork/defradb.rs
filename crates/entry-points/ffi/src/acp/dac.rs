use std::ffi::c_char;

use crate::helpers::get_rt;
use crate::request::{on_scope, Request};
use crate::target::go_string;
use crate::types::DefraResult;
use crate::{ffi_async, ffi_entry, try_ffi};

/// Go's `acp.ErrFailedToAddDocActorRelationship`, which wraps every refusal
/// from document access control.
pub(crate) const ERR_ADD_DOC_ACTOR_RELATIONSHIP: &str =
    "failed to add document actor relationship with acp";
/// Go's `acp.ErrFailedToDeleteDocActorRelationship`.
pub(crate) const ERR_DELETE_DOC_ACTOR_RELATIONSHIP: &str =
    "failed to delete document actor relationship with acp";

/// Add a DAC policy.
///
/// Accepts a policy definition in YAML or JSON format.
/// Returns a JSON object with the policy ID:
/// ```json
/// { "PolicyID": "sha256_hash_of_policy" }
/// ```
///
/// # Safety
///
/// `policy` must be a valid null-terminated UTF-8 string containing
/// the policy definition in YAML or JSON format.
/// Adds the document access-control policy `policy` (YAML), created by the
/// identity `identity_ptr` names, and answers with `{"PolicyID": ...}`.
///
/// # Safety
///
/// `policy` must be null or a valid null-terminated string.
pub unsafe fn defra_acp_dac_policy_add(
    node_ptr: usize,
    identity_ptr: usize,
    policy: *const c_char,
) -> DefraResult {
    ffi_entry! {
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        try_ffi!(request.require_node("policy add"));
        let policy = go_string(policy);
        let context = request.context();
        let runner = try_ffi!(request.runner());
        // The core checks the creator and the policy, and stores it with the
        // node's document ACP.
        ffi_async!(caller, {
            let policy_id = runner
                .add_dac_policy_as(&context, &policy)
                .await
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "PolicyID": policy_id }).to_string())
        })
    }
}

/// Add a DAC actor relationship (share document access with target).
///
/// The requestor must be the document owner. Relation can be:
/// - "reader" - read access
/// - "updater" - read + update access
/// - "deleter" - read + delete access
///
/// Answers with Go's `AddActorRelationshipResult`:
/// ```json
/// { "ExistedAlready": false }  // true when the relationship already existed
/// ```
///
/// # Safety
///
/// All string parameters must be valid null-terminated UTF-8 strings.
/// Adds the relation `relation` between `actor` and document `doc_id` of
/// collection `collection`, as the identity `identity_ptr` names, and
/// answers with the result as JSON.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated string.
pub unsafe fn defra_acp_dac_relationship_add(
    node_ptr: usize,
    identity_ptr: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    relation: *const c_char,
    actor: *const c_char,
) -> DefraResult {
    ffi_entry! {
        let rt = try_ffi!(get_rt());
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        try_ffi!(request.require_node("document relationship changes"));

        let requestor_str = request.identity.clone().unwrap_or_default();
        let target_str = go_string(actor);
        let collection_id_str = go_string(collection);
        let doc_id_str = go_string(doc_id);
        let relation_str = go_string(relation);

        // Go checks collection name first (via GetCollectionByName)
        if collection_id_str.is_empty() {
            return DefraResult::error("collection name can't be empty");
        }

        // Then validates remaining required arguments (matches Go bridge.go validation)
        if requestor_str.is_empty()
            || target_str.is_empty()
            || doc_id_str.is_empty()
            || relation_str.is_empty()
        {
            return DefraResult::error(
                "missing a required argument needed to add doc actor relationship.",
            );
        }

        // Every change is an operation of the policy's relationship log,
        // recorded by the node's relationship client as HTTP's is.
        let node = try_ffi!(request.node_handle());
        let scope = try_ffi!(request.node_scope());
        let result = crate::helpers::block_on(rt, async {
            let changed = on_scope!(node, &scope, |scoped| {
                scoped
                    .add_dac_actor_relationship(&collection_id_str, &doc_id_str, &relation_str, &target_str)
                    .await
            })
            .map_err(|e| e.to_string())?;
            Ok::<String, String>(serde_json::json!({ "ExistedAlready": changed }).to_string())
        });

        match result {
            Ok(json) => DefraResult::success(json),
            Err(e) if e.starts_with(ERR_ADD_DOC_ACTOR_RELATIONSHIP) => DefraResult::error(e),
            Err(e) => DefraResult::error(format!("{ERR_ADD_DOC_ACTOR_RELATIONSHIP}: {e}")),
        }
    }
}

/// Delete a DAC actor relationship (revoke document access from target).
///
/// The requestor must be the document owner.
///
/// Answers with Go's `DeleteActorRelationshipResult`:
/// ```json
/// { "RecordFound": true }  // false when there was no such relationship
/// ```
///
/// # Safety
///
/// All string parameters must be valid null-terminated UTF-8 strings.
/// Deletes the relation `relation` between `actor` and document `doc_id` of
/// collection `collection`, as the identity `identity_ptr` names, and
/// answers with the result as JSON.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated string.
pub unsafe fn defra_acp_dac_relationship_delete(
    node_ptr: usize,
    identity_ptr: usize,
    collection: *const c_char,
    doc_id: *const c_char,
    relation: *const c_char,
    actor: *const c_char,
) -> DefraResult {
    ffi_entry! {
        let rt = try_ffi!(get_rt());
        let request = try_ffi!(Request::resolve(node_ptr, identity_ptr));
        try_ffi!(request.require_node("document relationship changes"));

        let requestor_str = request.identity.clone().unwrap_or_default();
        let target_str = go_string(actor);
        let collection_id_str = go_string(collection);
        let doc_id_str = go_string(doc_id);
        let relation_str = go_string(relation);

        // Go checks collection name first (via GetCollectionByName)
        if collection_id_str.is_empty() {
            return DefraResult::error("collection name can't be empty");
        }

        // Then validates remaining required arguments (matches Go bridge.go validation)
        if requestor_str.is_empty()
            || target_str.is_empty()
            || doc_id_str.is_empty()
            || relation_str.is_empty()
        {
            return DefraResult::error(
                "missing a required argument needed to delete doc actor relationship.",
            );
        }

        // Every change is an operation of the policy's relationship log,
        // recorded by the node's relationship client as HTTP's is.
        let node = try_ffi!(request.node_handle());
        let scope = try_ffi!(request.node_scope());
        let result = crate::helpers::block_on(rt, async {
            let changed = on_scope!(node, &scope, |scoped| {
                scoped
                    .delete_dac_actor_relationship(&collection_id_str, &doc_id_str, &relation_str, &target_str)
                    .await
            })
            .map_err(|e| e.to_string())?;
            Ok::<String, String>(serde_json::json!({ "RecordFound": changed }).to_string())
        });

        match result {
            Ok(json) => DefraResult::success(json),
            Err(e) if e.starts_with(ERR_DELETE_DOC_ACTOR_RELATIONSHIP) => DefraResult::error(e),
            Err(e) => DefraResult::error(format!("{ERR_DELETE_DOC_ACTOR_RELATIONSHIP}: {e}")),
        }
    }
}
