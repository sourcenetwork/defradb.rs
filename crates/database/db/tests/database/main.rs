//! Database construction, action registry, at-rest encryption and the
//! client API.
#[path = "../common/mod.rs"]
mod common;

mod action;
#[cfg(feature = "car-backup")]
mod backup_batches;
#[cfg(feature = "car-backup")]
mod backup_crypt;
#[cfg(feature = "car-backup")]
mod backup_export;
#[cfg(feature = "car-backup")]
mod backup_import;
#[cfg(feature = "car-backup")]
mod backup_incremental;
mod client_block;
mod client_schema;
mod db;
mod encryption;
mod storage_stats;

mod projection_context;
