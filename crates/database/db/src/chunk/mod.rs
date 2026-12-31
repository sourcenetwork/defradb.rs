//! Text chunking for `@chunk` fields.
//!
//! `sync` writes chunk documents in the parent's transaction, and [`access`]
//! decides who may read them outside a query. [`window`] is an older
//! fixed-size splitter that only the benchmark fixtures use.

pub use chunk_split::{hash, split};

pub use config::{chunk_config, chunk_cutter, verified_cut};
pub use cutters::NodeCutters;
pub use owner::ChunkOwner;
pub use user_writes::ensure_admin_changeable;

pub mod access;
mod config;
mod cutters;
#[cfg(feature = "p2p")]
pub(crate) mod follow;
pub mod guard;
pub mod id;
mod owner;
pub(crate) mod peer_create;
pub(crate) mod peer_delete;
pub(crate) mod purge;
pub(crate) mod rebuild;
pub(crate) mod replace_late;
pub(crate) mod source;
pub(crate) mod sync;
pub(crate) mod user_writes;
pub mod window;
