//! Transaction lifecycle and the transaction registry.
#[path = "../common/mod.rs"]
mod common;

mod guard;
mod index_statement;
mod lifecycle;
mod registry_suite;
mod requests;
mod schema_view;
mod statement_savepoint;

mod abort_callbacks;
mod context_ownership;
mod ownership;
mod peers;
mod store_release;
mod view_statement;
