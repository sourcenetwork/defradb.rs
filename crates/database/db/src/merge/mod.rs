//! P2P merge, broadcast, document push and searchable-encryption artifacts.

use std::sync::Arc;

use blockstore::Blockstore;

use crate::database::DB;

pub mod acp_merge_handler;
#[cfg(feature = "p2p")]
pub mod broadcast_mutator;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gate_conformance_tests;
pub mod governance;
#[cfg(feature = "p2p")]
pub mod head_provider;
pub mod merge_handler;
#[cfg(not(target_arch = "wasm32"))]
pub mod pooled;
#[cfg(feature = "p2p")]
pub mod push_docs;
#[cfg(feature = "p2p")]
pub mod push_docs_common;
pub mod push_docs_creator;
#[cfg(feature = "p2p")]
mod push_docs_network;
#[cfg(feature = "p2p")]
pub mod push_docs_replay;
#[cfg(feature = "p2p")]
pub mod redriven_sink;
pub mod replica;
#[cfg(feature = "p2p")]
pub mod replication;
#[cfg(feature = "p2p")]
pub mod replication_ack;
pub mod se;
#[cfg(not(target_arch = "wasm32"))]
pub mod se_key_handle;
#[cfg(feature = "p2p")]
#[cfg(not(target_arch = "wasm32"))]
pub mod se_query_transport;
#[cfg(feature = "p2p")]
pub mod txn_broadcaster;
pub mod unsigned;

pub use acp_merge_handler::{AcpMergeError, AcpMergeHandler};
#[cfg(feature = "p2p")]
pub use broadcast_mutator::{pooled_se_repusher, BroadcastMutator, BroadcastSeOptions};
#[cfg(feature = "p2p")]
pub use head_provider::DbHeadProvider;
pub use merge_handler::{DbMergeHandler, MergeError, DEFAULT_MAX_MERGE_DEPTH};
#[cfg(not(target_arch = "wasm32"))]
pub use pooled::PooledMergeHandler;
#[cfg(feature = "p2p")]
pub use push_docs::{
    push_existing_docs, push_existing_docs_by_id, push_existing_docs_with_config,
    retry_collection_commit, retry_doc, PushExistingDocsSeOptions, SelectedPushStop, StopOnDrop,
};
#[cfg(feature = "p2p")]
pub use push_docs_replay::ReplayPushConfig;
#[cfg(feature = "p2p")]
pub use redriven_sink::SyncRedrivenSink;
pub use replica::{ReplicaOwnership, ReplicaRegistration};
#[cfg(feature = "p2p")]
pub use replication::{
    attach_failure_channel, create_acp_merge_handler, create_broadcast_mutator,
    create_head_provider, create_replication_stack, create_replication_stack_with_max_merge_depth,
    load_document_head_blocks, load_persisted_collections, ReplicationStack,
};
#[cfg(feature = "p2p")]
pub use replication_ack::{document_heads_acknowledged, replication_acknowledged};
pub use se::{
    fetch_doc_ids, generate_doc_artifacts, generate_field_artifact, store_artifacts, FieldQuery,
    SeArtifactRepusher,
};
#[cfg(not(target_arch = "wasm32"))]
pub use se::{FieldValueQuery, SECoordinator};
#[cfg(not(target_arch = "wasm32"))]
pub use se_key_handle::{
    empty_se_key_handle, filled_se_key_handle, load_se_key, store_se_key, SeKeyHandle,
    SeKeyMaterial,
};
#[cfg(all(feature = "p2p", not(target_arch = "wasm32")))]
pub use se_query_transport::DbMergeSeQueryTransport;
#[cfg(feature = "p2p")]
pub use txn_broadcaster::SyncTxnBroadcaster;

/// Build the merge handler a node's replication stack or parked replay uses.
pub fn create_merge_handler<B>(db: Arc<DB>, blockstore: Arc<B>) -> DbMergeHandler
where
    B: Blockstore + 'static,
{
    create_merge_handler_with_max_merge_depth(db, blockstore, DEFAULT_MAX_MERGE_DEPTH)
}

/// Build a merge handler that takes at most `max_merge_depth` blocks per turn.
pub fn create_merge_handler_with_max_merge_depth<B>(
    db: Arc<DB>,
    blockstore: Arc<B>,
    max_merge_depth: usize,
) -> DbMergeHandler
where
    B: Blockstore + 'static,
{
    DbMergeHandler::new_with_max_merge_depth(db, blockstore, max_merge_depth)
        .with_single_history_turn()
}
