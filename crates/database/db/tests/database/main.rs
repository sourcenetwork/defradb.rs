//! Database construction, action registry, at-rest encryption and the
//! client API.
#[path = "../common/mod.rs"]
mod common;

mod action;
mod backup_batches;
mod backup_crypt;
mod backup_export;
mod backup_import;
mod backup_incremental;
mod client_block;
mod db;
mod encryption;
mod storage_stats;

mod projection_context;
