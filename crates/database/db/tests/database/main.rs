//! Database construction, action registry, at-rest encryption and the
//! client API.
#[path = "../common/mod.rs"]
mod common;

mod action;
mod backup_export;
mod client_block;
mod client_import;
mod db;
mod encryption;
mod storage_stats;

mod projection_context;
