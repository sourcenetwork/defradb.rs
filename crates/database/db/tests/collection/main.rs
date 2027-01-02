//! Collection CRUD, caching, naming, ACP, selection and deletion.
#[path = "../common/mod.rs"]
mod common;

mod acp;
mod add_collection;
mod blob_pieces;
mod cache;
mod create_gate;
mod delete;
mod encrypted_index_client;
mod encrypted_index_concurrent;
mod fulltext_index_status;
mod graphql_names;
mod if_missing;
mod index_projection;
mod local_only;
mod map;
mod name;
mod part_ids;
mod prune_history_pages;
mod prune_history_writers;
mod purge;
mod relation_identity;
mod retriever;
mod schema_publication;
mod schema_write_conflicts;
mod selector;
mod snapshot;
mod stream;
mod truncate;
mod truncate_under_writers;
mod validation;

mod series;
