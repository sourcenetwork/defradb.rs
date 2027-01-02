#![recursion_limit = "4096"]
#![allow(
    clippy::approx_constant,
    clippy::needless_update,
    clippy::module_inception
)]

mod acp;
mod backup;
mod blob;
mod chunk;
mod collection;
mod collection_link_recovery;
mod collection_version;
mod cursor;
mod dagless;
mod downsample_windows;
mod embedding;
mod encryption;
mod explain;
mod export;
mod index;
mod issues;
mod matchers;
mod mutation;
mod net;
mod node;
mod pending_frontier;
mod pg_compat;
mod proximity;
mod quarantine;
mod query;
mod searchable_encryption;
mod signature;
mod subscription;
mod truncate_deferred_indexes;
mod txn;
mod vector_codes_only;
mod vector_diskann_settings;
mod vector_drop_pending;
mod vector_epoch;
mod vector_merge;
mod view;
mod view_sync_actions;
