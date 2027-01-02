use std::collections::hash_map::Entry;
use std::sync::Arc;

use prolly::{Hash, Node};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};

use super::{node_error, node_key, read_node, read_roots, Pending, ProllyTxn};
use crate::corekv::{Result, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn};

/// One publication of a tree's complete live roots, with the pending nodes
/// those roots need, taken by [`super::ProllyNodes::publication`].
///
/// [`Self::stage`] writes it into a transaction; the caller's commit
/// publishes it, and [`super::ProllyNodes::published`] then drops the nodes it
/// carried from the pending set. Cloning it is cheap: it shares the pending
/// nodes as they were when it was taken.
#[derive(Clone)]
pub struct Publication {
    pub(super) writes: Arc<RapidHashMap<Hash, Pending>>,
    /// The key that holds the tree's roots.
    pub(super) key: Vec<u8>,
    /// The key that holds the order of the publication that wrote them.
    pub(super) order: Vec<u8>,
    pub(super) roots: Vec<Hash>,
    /// The put generation it carries: every pending node put at or before it.
    pub(super) taken: u64,
    /// The handle that took it: [`super::ProllyNodes`]'s `owner`.
    pub(super) owner: u128,
}

impl RetryAttemptFn for Publication {
    fn run<'txn>(&'txn mut self, txn: &'txn mut dyn RetryTxn) -> RetryAttemptFuture<'txn> {
        Box::pin(async move {
            self.stage(txn).await?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

impl Publication {
    /// Stages the publication in `txn`: reads the tree's live roots
    /// (validated, so a publication of the same tree that commits first runs
    /// the attempt again), writes the pending nodes the roots reach and any
    /// stored node no previous root of the tree proves live, and replaces the
    /// tree's roots, removing them when there are none. Call it once in every
    /// attempt of the transaction that publishes the roots; each attempt
    /// stages the same writes. A root naming a node neither pending nor
    /// stored fails with [`prolly::Error::MissingNode`].
    ///
    /// The tree's roots are stored with the handle and put generation of the
    /// publication that wrote them; both are read validated in the same
    /// transaction. A publication taken earlier than the stored one, by the
    /// same handle,
    /// would put back roots the newer one replaced, and a reclaim would then
    /// delete the nodes only the newer roots name: staging it fails with
    /// "stale publication", and a transaction that retries stages it again
    /// against the roots that beat it and fails the same way. Publications
    /// from a different handle replace the roots as they commit. The order
    /// stays stored when the roots are removed.
    pub async fn stage<T>(&self, txn: &mut T) -> Result<()>
    where
        T: ProllyTxn + ?Sized,
    {
        self.refuse_stale(&*txn).await?;
        let previous = read_roots(&*txn, &self.key).await?;
        self.write_reachable(txn, previous).await?;
        // Kept when the roots are removed: a publication taken before the
        // removal must not bring them back.
        txn.write(&self.order, &self.order_value()).await?;
        if self.roots.is_empty() {
            return txn.remove(&self.key).await;
        }
        let encoded: Vec<_> = self.roots.iter().flat_map(|root| root.0).collect();
        txn.write(&self.key, &encoded).await
    }

    /// The bytes stored under [`Self::order`]: the handle, then the put
    /// generation, each biggest byte first (`proofs/lean/PublicationOrder.lean`).
    fn order_value(&self) -> Vec<u8> {
        let mut order = Vec::with_capacity(ORDER_LEN);
        order.extend_from_slice(&self.owner.to_be_bytes());
        order.extend_from_slice(&self.taken.to_be_bytes());
        order
    }

    /// Fails when the tree's roots were written by a later publication of the
    /// same handle.
    async fn refuse_stale<T>(&self, txn: &T) -> Result<()>
    where
        T: ProllyTxn + ?Sized,
    {
        let Some(stored) = txn.read(&self.order).await? else {
            return Ok(());
        };
        let (owner, taken) = stored
            .split_at_checked(size_of::<u128>())
            .and_then(|(owner, taken)| {
                Some((
                    u128::from_be_bytes(owner.try_into().ok()?),
                    u64::from_be_bytes(taken.try_into().ok()?),
                ))
            })
            .ok_or_else(|| {
                crate::corekv::Error::Other("the stored publication order is malformed".into())
            })?;
        if owner == self.owner && taken > self.taken {
            return Err(crate::corekv::Error::Other(format!(
                "stale publication: publication {taken} of the same handle committed the tree's roots after this one (publication {}) was taken",
                self.taken
            )));
        }
        Ok(())
    }

    async fn write_reachable<T>(&self, txn: &mut T, previous: Vec<Hash>) -> Result<()>
    where
        T: ProllyTxn + ?Sized,
    {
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
                if previous.contains(&*txn, hash, *level, upper).await? {
                    continue;
                }
            }

            let stored;
            let bytes = if let Some(pending) = self.writes.get(&hash) {
                pending.bytes.as_slice()
            } else {
                stored = read_node(&*txn, hash).await?;
                &stored
            };
            let node = Node::decode(bytes).map_err(node_error)?;
            if position.is_none()
                && previous
                    .contains(&*txn, hash, node.level, node.last_key())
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
            txn.write(&node_key(&hash), bytes).await?;
        }
        Ok(())
    }
}

/// The bytes of a stored publication order: the owner, then the put generation.
const ORDER_LEN: usize = size_of::<u128>() + size_of::<u64>();

struct Candidate {
    hash: Hash,
    position: Option<(u8, Vec<u8>)>,
}

struct PreviousTree {
    roots: Vec<Hash>,
    decoded: RapidHashMap<Hash, Node>,
}

impl PreviousTree {
    async fn contains<T>(
        &mut self,
        txn: &T,
        target: Hash,
        target_level: u8,
        upper: &[u8],
    ) -> Result<bool>
    where
        T: ProllyTxn + ?Sized,
    {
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
