//! The node API's operations as every surface that serves it answers them:
//! the validation a request gets before the core sees it, the core call, and
//! the shape and status of its answer. HTTP and the P2P RPC run these and
//! differ only in how they read a request and write an answer, so a request
//! means the same on both.
//!
//! A failure is the [`ErrorAnswer`] a surface renders as its own error.
//!
//! An operation whose request is checked before the context is read takes
//! the context as a closure it calls after the check, so a request that is
//! wrong in itself is refused as such whatever the transaction it names.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a refusal here is the answer a surface renders, status and body, not an error of this crate"
    )
)]

#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
mod backup;
mod collections;
mod document_access;
mod indexes;
mod lenses;
mod node;
mod node_access;
#[cfg(not(target_arch = "wasm32"))]
mod store_backups;

#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub use backup::{
    export_options, upload_failed, BackupLimits, ChainUpload, ExportRequest, SentChain,
    UploadCount, MAX_EXPORT_COLLECTIONS,
};
pub use collections::{
    collection_exists, delete_collection_versions, delete_collections, get_collections,
    list_actions, patch_collections, prune_history, purge_documents, set_active_collection,
    truncate_collection, CollectionNames,
};
pub use document_access::{
    add_doc_relationship, add_doc_relationships, add_policy, decide_doc_access,
    delete_doc_relationship, document_acp_status, get_policy, has_doc_relationship,
    list_doc_relationships, list_policies, own_documents, DOCUMENT_ACP_OFF,
};
pub use indexes::{
    add_encrypted_index, all_encrypted_indexes, create_index, delete_encrypted_index, delete_index,
    encrypted_indexes, list_all_indexes, list_indexes,
};
pub use lenses::{add_lens, list_lenses, set_migration};
pub use node::{
    dump, key_type, node_identity, node_options, purge, schema, signed_block, storage_stats,
    verify_batch, verify_block_signature, version, PurgeOperations, PurgeRefusal,
    STORAGE_SCAN_RUNNING,
};
pub use node_access::{
    add_collection_relationship, add_node_relationship, add_node_relationships,
    change_source_permission, delete_collection_relationship, delete_node_relationship,
    disable_node_acp, enable_node_acp, explain_node_acp, node_acp_owner, node_acp_status,
    re_enable_node_acp, NODE_ACP_UNAVAILABLE,
};
#[cfg(not(target_arch = "wasm32"))]
pub use store_backups::{
    create_store_backup, list_store_backups, outside_a_transaction, purge_store_backups,
    STORE_BACKUP_IN_TRANSACTION,
};

use defra_core::RequestContext;
use query::error::ErrorAnswer;

/// The closure an operation calls, after it has checked its request, to read
/// the context the request names.
pub trait ContextCallback<E>: FnOnce() -> Result<RequestContext, E> {}

impl<CallbackImplementation, E> ContextCallback<E> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> Result<RequestContext, E>
{
}

/// The result of a served operation.
pub type Served<T> = std::result::Result<T, ErrorAnswer>;

/// What a node that does not serve collection management answers, with status
/// 503, to checking, deleting and pruning collections and to listing actions.
pub const COLLECTION_MANAGEMENT_OFF: &str = "Collection management operations are not enabled.";

fn answer(error: crate::Error) -> ErrorAnswer {
    ErrorAnswer::from(&error)
}

fn query_answer(error: query::QueryError) -> ErrorAnswer {
    ErrorAnswer::from(&error)
}
