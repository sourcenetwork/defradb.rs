//! A transaction's changes to one generation's positions, applied to its
//! persisted tree in one pass before the transaction commits.

use std::collections::BTreeMap;

use cid::Cid;
use datastore::NamespaceView;
use prolly::tree::{Tree, DEFAULT_TARGET};
use storage::keys::view::GroupingIdBytes;

use super::node_store::TxnNodes;
use super::root_key::{persisted_root, write_root, PersistedRoot};
use super::tree_key::{tree_key, TREE_KEY_LEN};
use crate::error::{Error, Result};

/// The position puts and deletes the serving-the-winner step makes in one
/// transaction for one generation, as view-level tree entries.
///
/// The step records into it; [`TreeEdits::apply`] edits the persisted tree
/// to match, and must run in the same transaction, after the last step.
#[derive(Debug, Default)]
#[must_use = "the edits reach the tree only through `apply`"]
pub struct TreeEdits {
    changes: BTreeMap<[u8; TREE_KEY_LEN], Option<Vec<u8>>>,
}

impl TreeEdits {
    /// No change yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that the position `output_index` of `grouping_id` now holds
    /// `cid`.
    pub fn put(&mut self, grouping_id: &GroupingIdBytes, output_index: u32, cid: &Cid) {
        self.changes
            .insert(tree_key(grouping_id, output_index), Some(cid.to_bytes()));
    }

    /// Records that the position `output_index` of `grouping_id` is gone.
    pub fn delete(&mut self, grouping_id: &GroupingIdBytes, output_index: u32) {
        self.changes
            .insert(tree_key(grouping_id, output_index), None);
    }

    /// Whether nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Edits the persisted tree of `generation` of the view `view` by every
    /// recorded change, in the caller's transaction: it reads the root key
    /// with a validated get, rewrites the paths the changes reach, stores
    /// the nodes the new root reaches that the old tree did not hold, and
    /// writes the new root. A generation that keeps no tree is left alone.
    /// Returns how many nodes it stored.
    pub async fn apply(
        self,
        headstore: &NamespaceView,
        view: u32,
        generation: u64,
    ) -> Result<usize> {
        if self.changes.is_empty() {
            return Ok(0);
        }
        let PersistedRoot::Kept(root) = persisted_root(headstore, view, generation).await? else {
            return Ok(0);
        };
        let mut nodes = TxnNodes::new(headstore);
        let mut tree = Tree::from_root(root, DEFAULT_TARGET);
        for (key, value) in self.changes {
            match value {
                Some(value) => tree.insert(&mut nodes, key.to_vec(), value).await,
                None => tree.remove(&mut nodes, &key).await,
            }
            .map_err(Error::ViewTree)?;
        }
        let written = nodes.write(tree.root()).await?;
        if tree.root() != root {
            write_root(headstore, view, generation, tree.root()).await?;
        }
        Ok(written)
    }
}
