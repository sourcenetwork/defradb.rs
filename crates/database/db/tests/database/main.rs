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
mod db;
mod encryption;
#[cfg(feature = "car-backup")]
mod legacy_diskann_l_build;
mod storage_stats;

mod projection_context;
