//! Database construction, action registry and at-rest encryption.
#[path = "../common/mod.rs"]
mod common;

mod action;
mod db;
mod encryption;
mod projection_context;
mod storage_stats;
