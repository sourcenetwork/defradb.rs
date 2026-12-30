//! P2P merge, broadcast, document push and searchable-encryption artifacts.

pub mod acp_merge_handler;
#[cfg(feature = "p2p")]
pub mod broadcast_mutator;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gate_conformance_tests;
pub mod governance;
pub mod head_provider;
pub mod merge_handler;
#[cfg(not(target_arch = "wasm32"))]
pub mod pooled;
#[cfg(feature = "p2p")]
pub mod push_docs;
pub mod push_docs_common;
pub mod push_docs_creator;
#[cfg(feature = "p2p")]
mod push_docs_network;
#[cfg(feature = "p2p")]
pub mod push_docs_replay;
#[cfg(feature = "p2p")]
pub mod redriven_sink;
pub mod replica;
pub mod replication;
#[cfg(feature = "p2p")]
pub mod replication_ack;
pub mod se;
#[cfg(not(target_arch = "wasm32"))]
pub mod se_key_handle;
#[cfg(all(not(target_arch = "wasm32"), feature = "p2p"))]
pub mod se_query_transport;
pub mod se_repusher;
#[cfg(feature = "p2p")]
pub mod txn_broadcaster;
pub mod unsigned;

pub use acp_merge_handler::{AcpMergeError, AcpMergeHandler};
#[cfg(feature = "p2p")]
pub use broadcast_mutator::{BroadcastMutator, BroadcastSeOptions};
pub use head_provider::DbHeadProvider;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
pub(crate) use merge_handler::ImportWrite;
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
    attach_failure_channel, create_broadcast_mutator, create_replication_stack,
    create_replication_stack_with_max_merge_depth, load_persisted_collections, ReplicationStack,
};
pub use replication::{
    create_acp_merge_handler, create_head_provider, create_merge_handler, load_document_head_blocks,
};
#[cfg(feature = "p2p")]
pub use replication_ack::{document_heads_acknowledged, replication_acknowledged};
pub use se::{
    fetch_doc_ids, generate_doc_artifacts, generate_field_artifact, store_artifacts, FieldQuery,
};
#[cfg(not(target_arch = "wasm32"))]
pub use se::{FieldValueQuery, SECoordinator};
#[cfg(not(target_arch = "wasm32"))]
pub use se_key_handle::{
    empty_se_key_handle, filled_se_key_handle, load_se_key, store_se_key, SeKeyHandle,
    SeKeyMaterial,
};
#[cfg(all(not(target_arch = "wasm32"), feature = "p2p"))]
pub use se_query_transport::DbMergeSeQueryTransport;
pub use se_repusher::{pooled_se_repusher, SeArtifactRepusher};
#[cfg(feature = "p2p")]
pub use txn_broadcaster::SyncTxnBroadcaster;
