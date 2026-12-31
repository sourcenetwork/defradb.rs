//! Secondary index management, bulk indexing and vector backfill.
#[path = "../common/mod.rs"]
mod common;

mod backfill;
mod bulk;
mod create;
mod deferred;
mod deferred_task;
mod deferred_vector;
mod deferred_vector_count;
mod deferred_vector_limit;
mod drop;
mod duplicate;
mod fence;
mod legacy_json;
mod manager;
mod manager_value_extraction;
mod merged_crdt;
mod ordered_relation_keys;
mod patch;
mod publication;
mod reindex_resume;
mod under_writes;
