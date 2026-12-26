//! The node API over P2P: a peer sends an operation on a pinc stream, and this
//! node runs it in the core as the identity in its token, never as itself.

pub mod access;
mod access_client;
mod admission;
mod assembly;
mod client;
mod dispatch;
mod exact;
pub mod frame;
mod limits;
mod lists;
pub mod network;
mod network_client;
pub mod node;
mod node_client;
mod peer_dialer;
mod places;
mod schema;
mod schema_client;
mod serve;
pub mod sign_wire;
mod store_backup;
mod store_backup_client;
mod stream;

pub use assembly::DEFAULT_MAX_ANSWER;
pub use client::{CallError, RpcClient};
pub use dispatch::{RpcService, NODE_DOES_NOT_SIGN, VERA_NEEDS_SIGNATURE};
pub use limits::{
    RpcLimits, RpcLimitsError, BACKUPS_IN_ALL, DEFAULT_BACKUPS_PER_PEER, DEFAULT_CHAIN_SPOOL_BYTES,
    DEFAULT_MAX_LIST_ITEMS, DEFAULT_SIGNING_PER_PEER, SIGNING_IN_ALL,
};
pub use peer_dialer::{PeerDialer, PeerNameError};
pub use schema_client::CollectionSelection;
pub(crate) use serve::registrations;
pub use serve::{call_deadline, RpcSlot, DEFAULT_CALL_DEADLINE};
pub use store_backup::StoreBackupOperation;
pub use stream::{
    BackupExportRequest, Item, RpcExport, RpcSubscription, StreamOperation, WRITE_LIMIT,
};
