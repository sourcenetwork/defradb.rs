use std::collections::hash_map::Entry;
use std::sync::Arc;

use prolly::{Hash, Node};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};

use super::{node_error, node_key, read_node, read_roots, ROOTS_KEY};
use crate::corekv::{Result, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn};

pub(super) struct PublishNodes {
    pub(super) writes: Arc<RapidHashMap<Hash, Vec<u8>>>,
    pub(super) roots: Vec<Hash>,
}

impl RetryAttemptFn for PublishNodes {
    fn run<'txn>(&'txn mut self, txn: &'txn mut dyn RetryTxn) -> RetryAttemptFuture<'txn> {
        Box::pin(async move {
            let previous = read_roots(txn).await?;
            self.write_reachable(txn, previous).await?;
            let encoded: Vec<_> = self.roots.iter().flat_map(|root| root.0).collect();
            txn.set(ROOTS_KEY, &encoded).await?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

impl PublishNodes {
    async fn write_reachable(&self, txn: &mut dyn RetryTxn, previous: Vec<Hash>) -> Result<()> {
        let mut previous = PreviousTree {
            roots: previous,
            decoded: RapidHashMap::new(),
        };
        let mut seen: RapidHashSet<_> = previous.roots.iter().copied().collect();
        let mut fringe: Vec<_> = self
            .roots
            .iter()
            .map(|&hash| Candidate {
                hash,
                position: None,
            })
            .collect();

        while let Some(Candidate { hash, position }) = fringe.pop() {
            if !seen.insert(hash) {
                continue;
            }
            if let Some((level, upper)) = &position {
                if previous.contains(txn, hash, *level, upper).await? {
                    continue;
                }
            }

            let stored;
            let bytes = if let Some(bytes) = self.writes.get(&hash) {
                bytes.as_slice()
            } else {
                stored = read_node(txn, hash).await?;
                &stored
            };
            let node = Node::decode(bytes).map_err(node_error)?;
            if position.is_none()
                && previous
                    .contains(txn, hash, node.level, node.last_key())
                    .await?
            {
                continue;
            }
            if let Some(child_level) = node.level.checked_sub(1) {
                for item in node.items {
                    let child = Hash::from_slice(&item.value).map_err(node_error)?;
                    fringe.push(Candidate {
                        hash: child,
                        position: Some((child_level, item.key)),
                    });
                }
            }

            // Without a live path, reclaim can delete these bytes before we
            // commit. Stage them again, even if we just read them from storage.
            txn.set(&node_key(&hash), bytes).await?;
        }
        Ok(())
    }
}

struct Candidate {
    hash: Hash,
    position: Option<(u8, Vec<u8>)>,
}

struct PreviousTree {
    roots: Vec<Hash>,
    decoded: RapidHashMap<Hash, Node>,
}

impl PreviousTree {
    async fn contains(
        &mut self,
        txn: &dyn RetryTxn,
        target: Hash,
        target_level: u8,
        upper: &[u8],
    ) -> Result<bool> {
        for &root in &self.roots {
            let mut hash = root;
            let mut parent_level = None;
            loop {
                if hash == target {
                    return Ok(true);
                }
                // At the target's level an unequal hash ends the search.
                if parent_level.is_some_and(|level| level <= target_level.saturating_add(1)) {
                    break;
                }
                let node = match self.decoded.entry(hash) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let bytes = read_node(txn, hash).await?;
                        entry.insert(Node::decode(&bytes).map_err(node_error)?)
                    }
                };
                if node.level <= target_level
                    || parent_level.is_some_and(|level| node.level >= level)
                {
                    break;
                }
                // The candidate's largest key selects at most one child.
                // Comparing its hash before loading it also works across edits
                // that move a subtree to another parent or change tree height.
                let slot = node
                    .items
                    .partition_point(|item| item.key.as_slice() < upper);
                let Some(child) = node.items.get(slot) else {
                    break;
                };
                hash = Hash::from_slice(&child.value).map_err(node_error)?;
                parent_level = Some(node.level);
            }
        }
        Ok(false)
    }
}
