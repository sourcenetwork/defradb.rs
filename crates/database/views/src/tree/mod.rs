//! Each generation's view-level tree (The view-level tree and Synced tree
//! format in #3647, `ViewTreeEntry`): a prolly tree over the generation's
//! position keys `d/vi/`, keyed by grouping ID and output index, each value
//! the binary CID a position holds: a view item's, or at the reserved
//! index a group's empty version's header.
//!
//! Its entries are exactly the position keys, so every node holding the
//! same positions builds the same root, however it got them. The tree is kept
//! in the prolly-node store (`t`), its root under the generation's root key
//! `h/vp/`, and edited in the transaction that moves the positions
//! ([`TreeEdits`]). A generation of a `Dagless` view has no positions and no
//! root key, which is what says that it holds plain rows ([`serves_form`]).

mod edits;
mod from_positions;
mod node_store;
mod root_key;
mod tree_key;

pub use edits::TreeEdits;
pub use from_positions::{build_in_memory, compared_tree, served_tree, ServedTree};
pub use root_key::{
    drop_trees, persisted_root, read_node, serves_form, start, start_active, PersistedRoot,
};
pub use tree_key::{parse_tree_key, tree_key, TREE_KEY_LEN};
