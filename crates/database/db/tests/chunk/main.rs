//! Text chunking: chunk schemas, guards, windows, writes and key owners.
#[path = "../common/mod.rs"]
mod common;

mod admin_ops;
mod config;
mod delete;
mod embed_deferred;
mod embed_error;
mod embed_page;
mod embedding;
#[cfg(feature = "p2p")]
mod follow;
mod guard;
mod id;
mod key_owners;
mod kms_release;
mod lookup;
mod owner;
mod parent_collection;
mod race;
mod rank;
mod rank_unindexed;
mod read;
mod schema;
mod signed;
mod sync;
mod truncate;
mod unchanged_text;
mod user_writes;
mod verify;
mod window;
