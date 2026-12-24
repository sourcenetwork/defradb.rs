//! The node API's operations as every surface that serves it answers them:
//! the validation a request gets before the core sees it, the core call, and
//! the shape and status of its answer. HTTP and the P2P RPC run these and
//! differ only in how they read a request and write an answer, so a request
//! means the same on both.
//!
//! A failure is the [`ErrorAnswer`] a surface renders as its own error.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a refusal here is the answer a surface renders, status and body, not an error of this crate"
    )
)]

mod collections;
mod indexes;
mod lenses;

pub use collections::{
    collection_exists, delete_collection_versions, delete_collections, get_collections,
    list_actions, patch_collections, prune_history, purge_documents, set_active_collection,
    truncate_collection,
};
pub use indexes::{
    add_encrypted_index, all_encrypted_indexes, create_index, delete_encrypted_index, delete_index,
    encrypted_indexes, list_all_indexes, list_indexes,
};
pub use lenses::{add_lens, list_lenses, set_migration};

use query::error::ErrorAnswer;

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
