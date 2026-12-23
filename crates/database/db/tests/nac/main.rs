//! Node Access Control state, factory and trait wiring.
#[path = "../common/mod.rs"]
mod common;

mod chunk_switch_race;
mod collection_grants;
mod collection_owner;
mod collection_scope;
mod dropped_write;
mod permission_race;
mod reload_failure;
mod required;
mod tests;

mod transaction_scope;
mod watch;
