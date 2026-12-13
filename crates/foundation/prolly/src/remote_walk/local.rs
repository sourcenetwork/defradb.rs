//! The puller's own tree as the walk reads it: one entry at a time, a seek past
//! a key, and the test that a remote subtree is already part of it.

use std::sync::Arc;

use crate::{
    error::Result,
    hash::Hash,
    node::{Item, Node},
    store::Store,
    tree::load,
};

/// A position in the local tree: the path from the root to the current entry,
/// each level's node with the index of the item the path goes through.
///
/// A step dropped while a load is pending leaves a path that [`Local::settle`]
/// finishes, so the position is never lost.
pub(crate) struct Local<'s, S> {
    store: &'s S,
    root: Option<Hash>,
    path: Vec<(Arc<Node>, usize)>,
}

impl<'s, S> Local<'s, S>
where
    S: Store,
{
    /// A cursor on the first entry of the tree under `root`.
    pub(crate) async fn new(store: &'s S, root: Option<Hash>) -> Result<Self> {
        let mut local = Self {
            store,
            root,
            path: Vec::new(),
        };
        local.seek_after(None).await?;
        Ok(local)
    }

    /// The current entry, `None` past the last. Valid once [`Local::settle`]
    /// has returned.
    pub(crate) fn peek(&self) -> Option<&Item> {
        let (node, index) = self.path.last()?;
        node.items.get(*index)
    }

    /// Moves to the next entry.
    pub(crate) async fn advance(&mut self) -> Result<()> {
        if let Some((_, index)) = self.path.last_mut() {
            *index += 1;
        }
        self.settle().await
    }

    /// Moves to the first entry above `key`, or to the first entry for `None`,
    /// reading one node per level from the root. The position changes only
    /// once every level is read.
    pub(crate) async fn seek_after(&mut self, key: Option<&[u8]>) -> Result<()> {
        let mut path = Vec::new();
        let mut at = self.root;
        while let Some(hash) = at {
            let node = load(self.store, &hash).await?;
            let index = key.map_or(0, |key| {
                node.items
                    .partition_point(|item| item.key.as_slice() <= key)
            });
            at = match (node.level, node.items.get(index)) {
                (0, _) | (_, None) => None,
                (_, Some(item)) => Some(Hash::from_slice(&item.value)?),
            };
            path.push((node, index));
        }
        self.path = path;
        self.settle().await
    }

    /// Moves forward from the path's position to the nearest entry: a level
    /// read past its end goes up and on to its next item, and an internal item
    /// goes down to its first entry. Returns at once on an entry.
    pub(crate) async fn settle(&mut self) -> Result<()> {
        while let Some((node, index)) = self.path.last() {
            let Some(item) = node.items.get(*index) else {
                self.path.pop();
                if let Some((_, index)) = self.path.last_mut() {
                    *index += 1;
                }
                continue;
            };
            if node.level == 0 {
                return Ok(());
            }
            let child = load(self.store, &Hash::from_slice(&item.value)?).await?;
            self.path.push((child, 0));
        }
        Ok(())
    }

    /// The first key under `hash`, if the local tree holds the subtree `hash`
    /// at `level` with the last key `last`. Only a node reachable from the root
    /// proves its whole subtree is stored, so the test seeks from the root
    /// rather than asking the store for `hash`.
    pub(crate) async fn first_key_of(
        &self,
        hash: &Hash,
        level: u8,
        last: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        let Some(mut at) = self.root else {
            return Ok(None);
        };
        while at != *hash {
            let node = load(self.store, &at).await?;
            if node.level <= level {
                return Ok(None);
            }
            let index = node
                .items
                .partition_point(|item| item.key.as_slice() < last);
            let Some(item) = node.items.get(index) else {
                return Ok(None);
            };
            at = Hash::from_slice(&item.value)?;
            if node.level == level + 1 && at != *hash {
                return Ok(None);
            }
        }
        // The same hash is the same node, so its level and last key must be
        // the ones the peer's parent gives it.
        let mut node = load(self.store, hash).await?;
        if node.level != level || node.last_key() != last {
            return Ok(None);
        }
        loop {
            let Some(first) = node.items.first() else {
                return Ok(None);
            };
            if node.level == 0 {
                return Ok(Some(first.key.clone()));
            }
            node = load(self.store, &Hash::from_slice(&first.value)?).await?;
        }
    }
}
