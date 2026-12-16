#![recursion_limit = "4096"]
#![allow(
    clippy::approx_constant,
    clippy::needless_update,
    clippy::module_inception
)]

mod acp;
mod backup;
mod chunk;
mod collection;
mod collection_version;
mod cursor;
mod downsample_windows;
mod encryption;
mod explain;
mod export;
mod index;
mod issues;
mod matchers;
mod mutation;
mod net;
mod node;
mod pg_compat;
mod proximity;
mod query;
mod searchable_encryption;
mod signature;
mod subscription;
mod truncate_deferred_indexes;
mod txn;
mod vector_codes_only;
mod vector_diskann_settings;
mod vector_drop_pending;
mod vector_merge;
mod view;
