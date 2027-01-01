//! A prolly tree: a Merkle search tree whose chunk boundaries come from the
//! content, so the same entries always give the same root hash, whatever order
//! they were written in.
//!
//! Entries are byte keys and byte values, kept sorted by key. The bottom level
//! is cut into chunks after each item whose hash says so ([`hash::is_boundary`]);
//! each chunk becomes one item of the level above (its last key and its hash),
//! and so on until a level is one chunk: the root. An insert or a remove re-cuts
//! only the chunks around it, and [`Tree::apply`] makes many of them in one pass,
//! re-cutting each chunk they reach once. [`diff()`] walks two trees down only where their
//! hashes differ.
//!
//! `proofs/lean/ProllyTree.lean` proves chunking, history independence, the
//! one-pass [`Builder`], the windowed edit and the one-pass batch of edits walked
//! up to the root with the single-child collapse, [`diff()`]'s walk and the node encoding.
//!
//! `proofs/lean/ProllyRemoteWalk.lean` proves that a completed run of
//! [`RemoteWalk`]'s abstract walk reports what [`diff()`] does, under its store
//! assumptions. It does not cover the page and frontier protocol (the work
//! budget, the reservation, a dropped call) and does not prove the walk ends;
//! `proofs/tla/ProllyRemoteWalk.tla` models that protocol, and the Rust tests
//! run the walk to its end.
//!
//! The sync protocol this tree serves is modeled in `proofs/tla/ProllySync.tla`.

mod batch;
pub mod build;
pub mod cache;
mod chunk;
pub mod cursor;
pub mod diff;
mod edit;
pub mod error;
pub mod hash;
pub mod node;
pub mod remote_walk;
pub mod store;
pub mod tree;

pub use build::Builder;
pub use cache::{CacheStats, Cached};
pub use cursor::Entries;
pub use diff::{diff, Difference};
pub use error::{Error, Result};
pub use hash::Hash;
pub use node::{Item, Node, MAX_CHUNK_BYTES};
pub use remote_walk::{Fault, Occupancy, Progress, RemoteWalk, MAX_LEVEL};
pub use store::{MemStore, Store};
pub use tree::Tree;
