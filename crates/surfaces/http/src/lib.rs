//! HTTP server for DefraDB.
//!
//! Provides an Axum-based HTTP API compatible with Go DefraDB's API structure.
//! The current API is mounted under `/api/v1`; `/api/v0` remains available for
//! backwards compatibility.
//!
//! The operation traits in [`router`] and their error types are available
//! without the default `server` feature.
//!
//! # Endpoints
//!
//! ## Core
//! - `GET /health-check` - Health check
//! - `GET /api/v1/version` - Get version info
//!
//! ## GraphQL
//! - `POST /api/v1/graphql` - Execute GraphQL queries
//! - `GET /api/v1/graphql` - Execute GraphQL queries (via query params)
//! - `GET /api/v1/schema` - Get GraphQL schema
//!
//! ## Transactions
//! - `POST /api/v1/tx` - Begin a transaction
//! - `GET /api/v1/tx/{id}` - Query a transaction's outcome
//! - `POST /api/v1/tx/{id}` - Commit a transaction
//! - `DELETE /api/v1/tx/{id}` - Discard a transaction
//!
//! ## REST Collections (requires RestOperations)
//! - `GET /api/v1/collections` - List all collections
//! - `POST /api/v1/collections/{name}` - Create document(s)
//! - `GET /api/v1/collections/{name}` - List collection document IDs
//! - `PATCH /api/v1/collections/{name}` - Update documents matching a filter
//! - `DELETE /api/v1/collections/{name}` - Delete documents matching a filter
//! - `GET /api/v1/collections/{name}/document/{docID}` - Get document
//! - `PATCH /api/v1/collections/{name}/document/{docID}` - Update document
//! - `DELETE /api/v1/collections/{name}/document/{docID}` - Delete document
//! - `GET /api/v1/collections/{name}/document/{docID}/blob/{field}` - Read a Blob value or a byte range of it
//! - `POST /api/v1/collections/{name}/document/{docID}/blob/{field}/edit` - Change a part of a Blob value
//!
//! ## P2P (requires P2POperations)
//! The same routes are mounted under `/api/v0` for backwards compatibility.
//! - `GET /api/v1/p2p/info` - Get P2P node info (`handlers/p2p/peers.rs`)
//! - `GET /api/v1/p2p/shareable-address` - Get the single best shareable P2P address (`handlers/p2p/peers.rs`)
//! - `GET /api/v1/p2p/active-peers` - List connected peers in Go-compatible format (`handlers/p2p/peers.rs`)
//! - `POST /api/v1/p2p/connect` - Connect to peers in Go-compatible format (`handlers/p2p/peers.rs`)
//! - `POST /api/v1/p2p/disconnect` - Disconnect from peers in Go-compatible format (`handlers/p2p/peers.rs`)
//! - `GET /api/v1/p2p/peers/{peer_id}` - Everything known about one peer (`handlers/p2p/peers.rs`)
//! - `GET /api/v1/p2p/replicators` - List replicators (`handlers/p2p/replicators.rs`)
//! - `POST /api/v1/p2p/replicators` - Add replicator (`handlers/p2p/replicators.rs`)
//! - `DELETE /api/v1/p2p/replicators` - Remove replicator (`handlers/p2p/replicators.rs`)
//! - `GET /api/v1/p2p/collections` - List P2P collections (`handlers/p2p/collections.rs`)
//! - `POST /api/v1/p2p/collections` - Add P2P collections (`handlers/p2p/collections.rs`)
//! - `DELETE /api/v1/p2p/collections` - Remove P2P collections (`handlers/p2p/collections.rs`)
//! - `POST /api/v1/p2p/collections/sync-versions` - Sync collection versions (`handlers/p2p/collections.rs`)
//! - `POST /api/v1/p2p/collections/sync-branchable` - Sync branchable collection heads (`handlers/p2p/collections.rs`)
//! - `GET /api/v1/p2p/documents` - List P2P documents (`handlers/p2p/documents.rs`)
//! - `POST /api/v1/p2p/documents` - Add P2P documents (`handlers/p2p/documents.rs`)
//! - `DELETE /api/v1/p2p/documents` - Remove P2P documents (`handlers/p2p/documents.rs`)
//! - `POST /api/v1/p2p/documents/sync` - Sync specific documents (`handlers/p2p/documents.rs`)
//!
//! ## ACP (requires AcpOperations)
//! - `POST /api/v1/acp/document/policy` - Add policy
//! - `GET /api/v1/acp/policy` - List policies
//! - `GET /api/v1/acp/policy/{id}` - Get policy by ID
//!
//! ## Index (requires IndexOperations)
//! - `POST /api/v1/collections/{name}/indexes` - Create index
//! - `GET /api/v1/collections/{name}/indexes` - List a collection's indexes
//! - `GET /api/v1/collections/indexes` - List every collection's indexes
//! - `DELETE /api/v1/collections/{name}/indexes/{index}` - Drop index
//!
//! ## Storage
//! - `GET /api/v1/storage/stats` - Logical storage usage (Rust only)
//! - `POST /api/v1/storage/backups` - Back the store up (Rust only)
//! - `GET /api/v1/storage/backups` - List store backups (Rust only)
//! - `POST /api/v1/storage/backups/purge` - Purge old store backups (Rust only)
//! - `POST /api/v1/blobs` - Begin a Blob value upload
//! - `PATCH /api/v1/blobs/{upload}` - Send a part of a Blob value upload
//! - `GET /api/v1/blobs/{upload}` - How far a Blob value upload got
//! - `POST /api/v1/blobs/{upload}/commit` - End a Blob value upload
//! - `DELETE /api/v1/blobs/{upload}` - Forget a Blob value upload
//! - `POST /api/v1/pieces/gc` - Remove the Blob pieces no stored version names
//!
//! ## Backup (requires the node's `db::Client`)
//! - `POST /api/v1/backup/export` - Export a block backup, streamed
//! - `POST /api/v1/backup/import` - Import a block backup, streamed
//!
//! ## Views (requires the node's `db::Client`)
//! - `POST /api/v1/view` - Add a view
//! - `POST /api/v1/view/refresh` - Refresh views
//! - `POST /api/v1/views/gc` - Downsample history GC (Rust only)
//!
//! # Example
//!
//! ```ignore
//! use defra_http::Server;
//! use query::executor::QueryExecutor;
//!
//! fn main() {
//!     let runtime = edge::EdgeRuntime::start(edge::EdgeConfig::default()).unwrap();
//!     let edge = runtime.edge().clone();
//!     let server = Server::new(MyQueryExecutor::new(), edge.clone());
//!     edge.block_on(server.run()).unwrap().unwrap();
//!     runtime.shutdown().unwrap();
//! }
//! ```

#[cfg(feature = "server")]
pub mod auth_error;
#[cfg(feature = "server")]
pub mod auth_middleware;
#[cfg(feature = "server")]
pub mod client_signed;
#[cfg(feature = "server")]
mod client_signing;
#[cfg(feature = "server")]
mod client_signing_wire;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub mod collection_mgmt_adapter;
pub mod error;
#[cfg(feature = "server")]
pub mod go_paths;
#[cfg(feature = "server")]
pub mod handlers;
#[cfg(feature = "server")]
pub mod identity_extractor;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub mod index_adapter;
/// The node's NAC manager, as the HTTP API's [`router::NodeAcpOperations`].
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub mod nac_adapter;
#[cfg(feature = "server")]
pub mod openapi;
#[cfg(feature = "server")]
pub mod pool_layer;
#[cfg(feature = "server")]
pub mod query_context;
#[cfg(feature = "server")]
mod request_path;
#[cfg(feature = "server")]
pub mod request_scope;
#[cfg(feature = "server")]
pub mod route_permissions;
#[cfg(feature = "server")]
mod route_table;
pub mod router;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
mod tls;
#[cfg(feature = "server")]
mod unread_upload;
#[cfg(feature = "server")]
pub mod validation;

#[cfg(any(test, feature = "test-utils"))]
pub mod mock;

pub use error::{HttpError, Result};
#[cfg(feature = "server")]
pub use identity_extractor::{audience_for_url, ExtractIdentity, IdentityExtractionError};
#[cfg(feature = "server")]
pub use router::{
    create_router, create_router_with_rest, create_router_with_state, AppState, AppStateBuilder,
};
pub use router::{
    IndexFieldInfo, IndexInfo, IndexOperations, NacStatus, NodeAcpOperations, NodePermission,
    PurgeOperations, PurgeRefusal,
};
#[cfg(feature = "server")]
pub use server::{RouterTransform, Server, ServerConfig, DEFAULT_COMMIT_TIMEOUT_MS};
#[cfg(feature = "server")]
pub use tls::TlsConfig;

#[cfg(any(test, feature = "test-utils"))]
pub use mock::{
    FailingMockExecutor, FailingMockIndexOperations, FailingMockNodeAcpOperations,
    FailingMockP2POperations, FailingMockRestOperations, MockCall, MockClient,
    MockCollectionManagementOperations, MockIndexOperations, MockNodeAcpOperations,
    MockP2POperations, MockQueryExecutor, MockRestOperations,
};
