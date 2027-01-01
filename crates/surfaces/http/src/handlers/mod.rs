//! HTTP request handlers.
//!
//! This module contains handlers for all HTTP endpoints:
//! - GraphQL and transaction endpoints
//! - REST collection endpoints
//! - REST document endpoints
//! - P2P endpoints
//! - ACP (Access Control Policy) endpoints
//! - Index management endpoints
//! - Backup endpoints

pub mod acp;
pub mod actions;
pub mod backup;
pub mod batch;
pub(crate) mod blob_edit;
pub mod blob_read;
pub(crate) mod blob_uploads;
pub mod block;
pub mod ccip;
pub mod collection_selector;
pub mod collections;
mod delivery;
pub mod documents;
pub mod encrypted_index;
pub mod events;
pub mod graphql;
pub mod index;
pub mod lens;
pub mod nac;
pub mod openapi;
pub mod p2p;
pub(crate) mod piece_gc;
pub mod prune_history;
pub mod schema;
pub(crate) mod storage_backups;
pub(crate) mod storage_stats;
pub(crate) mod txn_header;
pub mod utility;
pub mod views;

// Re-export GraphQL handlers for backwards compatibility
pub use graphql::{
    graphql, graphql_get, graphql_transactional, health_check, schema, tx_begin, tx_commit,
    tx_discard, tx_outcome, version, GraphqlQueryParams, TransactionalQueryRequest, TxBeginQuery,
    TxBeginResponse, TxPathParam,
};

// Re-export REST handlers
pub use collections::{
    collection_exists, delete_collection_versions, delete_collections_by_names,
    get_collection_doc_ids, list_collections, patch_collection, purge_documents, set_active,
    truncate_collection, CollectionDocIdsResponse, PurgeDocumentsResponse,
};
pub use documents::{
    add_document, delete_document, delete_documents_with_filter, get_document, update_document,
    update_documents_with_filter,
};
