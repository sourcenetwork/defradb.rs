//! The node API over P2P: a peer sends an operation on a pinc stream, and this
//! node runs it in the core as the identity in its token, never as itself.

pub mod access;
mod access_client;
mod client;
mod dispatch;
mod exact;
pub mod frame;
pub mod network;
mod network_client;
pub mod node;
mod node_client;
mod schema;
mod schema_client;
mod serve;
pub mod sign_wire;
mod store_backup;
mod store_backup_client;
mod stream;

pub use client::{CallError, RpcClient};
pub use dispatch::{RpcService, NODE_DOES_NOT_SIGN, VERA_NEEDS_SIGNATURE};
pub use schema_client::CollectionSelection;
pub(crate) use serve::registrations;
pub use serve::{call_deadline, RpcSlot, DEFAULT_CALL_DEADLINE};
pub use store_backup::StoreBackupOperation;
pub use stream::{
    BackupExportRequest, Item, RpcExport, RpcSubscription, StreamOperation, WRITE_LIMIT,
};
