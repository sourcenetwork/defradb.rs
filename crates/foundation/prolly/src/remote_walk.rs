//! The differences between the local tree and a peer's, found by asking the
//! peer for its nodes level by level and storing none of them.
//!
//! The walk keeps the peer's tree as a queue of what is left, in key order:
//! entries, subtrees the local tree already holds, and subtrees still to read.
//! It merges that queue with a cursor on the local tree. A subtree the local
//! tree holds at the same level and last key is skipped unread: the local
//! entries between the subtree's lower bound and its first key are reported as
//! local only, and the cursor seeks past its last key. A subtree still to read
//! waits for its node, which is checked against the place its parent gives it.
//! Once every node asked for has arrived, all of them are opened in place, so
//! each round trip asks for the next level of every differing subtree at once.
//!
//! `proofs/lean/ProllyRemoteWalk.lean` proves the walk reports what `diff()`
//! reports.

mod check;
mod local;

use std::{cmp::Ordering, collections::VecDeque, num::NonZeroUsize};

use check::{check, Place};
pub use check::{Fault, MAX_LEVEL};
use local::Local;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use crate::{
    diff::Difference,
    error::{Error, Result},
    hash::Hash,
    node::{Item, Node},
    store::Store,
    tree::Tree,
};

/// The most pieces one [`RemoteWalk::advance`] call goes through before it
/// returns [`Progress::Page`], so a long run of equal entries yields too.
const SLICE: usize = 4096;

/// One piece of what is left of the peer's tree.
enum Pending {
    /// A peer entry.
    Entry(Item),
    /// A peer subtree the local tree holds: its first and last keys.
    Held { first: Vec<u8>, last: Vec<u8> },
    /// A peer subtree to read: its hash, and where its parent places it until
    /// it is asked for.
    Read { hash: Hash, place: Option<Place> },
}

/// A piece in the queue, and how many opened nodes it is the last child of:
/// those nodes stop counting against the frontier once it is consumed.
struct Piece {
    pending: Pending,
    closes: usize,
}

/// Why [`RemoteWalk::advance`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The page is full, or the slice of work is spent; call again for more.
    Page,
    /// The next difference needs the nodes [`RemoteWalk::wants`] lists.
    Nodes,
    /// Every difference has been reported.
    Done,
}

/// A diff of the local tree against a peer's tree whose nodes arrive as the
/// walk asks for them. After an error, drop it. An `advance` dropped before it
/// returns loses nothing: the next call picks up where it stopped.
pub struct RemoteWalk<'s, S> {
    local: Local<'s, S>,
    pending: VecDeque<Piece>,
    frontier: NonZeroUsize,
    /// Every peer subtree queued to read, so a node naming one twice is caught.
    queued: RapidHashSet<Hash>,
    /// Peer nodes asked for and not arrived, with the place each must fit.
    asked: RapidHashMap<Hash, Place>,
    /// Peer nodes arrived and not opened, with the key their entries are above.
    arrived: RapidHashMap<Hash, (Node, Option<Vec<u8>>)>,
    /// Peer nodes opened whose children are still queued.
    opened: usize,
}

impl<'s, S> RemoteWalk<'s, S>
where
    S: Store,
{
    /// A walk of `local`, read from `store`, against the peer tree under
    /// `remote`. At most `frontier` peer nodes are asked for or held at once
    /// (asked for and not arrived, arrived and not opened, or opened with
    /// children still queued), or the path to the next piece and its node
    /// when that path alone fills the frontier.
    pub async fn new(
        store: &'s S,
        local: &Tree,
        remote: Option<Hash>,
        frontier: NonZeroUsize,
    ) -> Result<Self> {
        let mut pending = VecDeque::new();
        let mut queued = RapidHashSet::new();
        let same = local.root == remote;
        if let (Some(hash), false) = (remote, same) {
            let place = Place {
                level: None,
                lower: None,
                last: None,
            };
            pending.push_back(Piece {
                pending: Pending::Read {
                    hash,
                    place: Some(place),
                },
                closes: 0,
            });
            queued.insert(hash);
        }
        let root = if same { None } else { local.root };
        Ok(Self {
            local: Local::new(store, root).await?,
            pending,
            frontier,
            queued,
            asked: RapidHashMap::new(),
            arrived: RapidHashMap::new(),
            opened: 0,
        })
    }

    /// The peer nodes to ask for now: subtrees not asked for yet, in key
    /// order, as many as the frontier has room for.
    pub fn wants(&mut self) -> Vec<Hash> {
        let held = self.asked.len() + self.arrived.len();
        // The opened ancestors of the next piece always count, so when the
        // walk waits on that piece with nothing in flight, it asks anyway.
        let blocked = matches!(
            self.pending.front(),
            Some(Piece {
                pending: Pending::Read { place: Some(_), .. },
                ..
            })
        );
        let room = self
            .frontier
            .get()
            .saturating_sub(held + self.opened)
            .max(usize::from(held == 0 && blocked));
        let mut wants = Vec::new();
        for piece in &mut self.pending {
            if wants.len() == room {
                break;
            }
            if let Pending::Read { hash, place } = &mut piece.pending {
                if let Some(place) = place.take() {
                    self.asked.insert(*hash, place);
                    wants.push(*hash);
                }
            }
        }
        wants
    }

    /// Takes the bytes the peer sent for `hash`, once they pass the checks for
    /// the place the walk asked for it.
    pub fn accept(&mut self, hash: &Hash, bytes: &[u8]) -> Result<()> {
        let place = self.asked.remove(hash).ok_or(Error::UnaskedNode(*hash))?;
        let node = check(hash, bytes, &place)
            .map_err(|fault| Error::BadRemoteNode { hash: *hash, fault })?;
        self.arrived.insert(*hash, (node, place.lower));
        Ok(())
    }

    /// Adds differences to `out` until it holds `page` of them, the walk needs
    /// a peer node it does not hold yet, or every difference is out. `left` is
    /// the local side and `right` the peer's, as in [`diff()`](crate::diff()).
    pub async fn advance(
        &mut self,
        out: &mut Vec<Difference>,
        page: NonZeroUsize,
    ) -> Result<Progress> {
        self.local.settle().await?;
        if self.asked.is_empty() {
            self.open_arrived().await?;
        }
        for _ in 0..SLICE {
            if out.len() >= page.get() {
                return Ok(Progress::Page);
            }
            let local = self.local.peek();
            let Some(piece) = self.pending.front_mut() else {
                let Some(item) = local else {
                    return Ok(Progress::Done);
                };
                out.push(only_local(item));
                self.local.advance().await?;
                continue;
            };
            match &mut piece.pending {
                Pending::Entry(remote) => match local.map(|item| item.key.cmp(&remote.key)) {
                    Some(Ordering::Less) => {
                        out.extend(local.map(only_local));
                        self.local.advance().await?;
                    }
                    Some(Ordering::Equal) => {
                        if local.is_some_and(|item| item.value != remote.value) {
                            out.push(Difference {
                                key: remote.key.clone(),
                                left: local.map(|item| item.value.clone()),
                                right: Some(remote.value.clone()),
                            });
                        }
                        self.consume();
                        self.local.advance().await?;
                    }
                    Some(Ordering::Greater) | None => {
                        out.push(Difference {
                            key: std::mem::take(&mut remote.key),
                            left: None,
                            right: Some(std::mem::take(&mut remote.value)),
                        });
                        self.consume();
                    }
                },
                Pending::Held { first, last } => {
                    if let Some(item) = local.filter(|item| item.key < *first) {
                        out.push(only_local(item));
                        self.local.advance().await?;
                    } else {
                        self.local.seek_after(Some(last.as_slice())).await?;
                        self.consume();
                    }
                }
                Pending::Read { hash, .. } => {
                    if !self.arrived.contains_key(hash) {
                        return Ok(Progress::Nodes);
                    }
                    self.open_front().await?;
                }
            }
        }
        Ok(Progress::Page)
    }

    /// Drops the piece at the front of the queue.
    fn consume(&mut self) {
        if let Some(piece) = self.pending.pop_front() {
            self.opened -= piece.closes;
        }
    }

    /// Replaces the arrived node at the front of the queue with its children.
    async fn open_front(&mut self) -> Result<()> {
        let Some(Piece {
            pending: Pending::Read { hash, .. },
            ..
        }) = self.pending.front()
        else {
            return Ok(());
        };
        let hash = *hash;
        let Some((node, lower)) = self.arrived.get(&hash) else {
            return Ok(());
        };
        let held = self
            .held_children(hash, node, lower.as_deref(), &mut RapidHashSet::new())
            .await?;
        let Some(piece) = self.pending.pop_front() else {
            return Ok(());
        };
        let mut children = self.children(hash, held, piece.closes + 1);
        while let Some(child) = children.pop() {
            self.pending.push_front(child);
        }
        Ok(())
    }

    /// Replaces every arrived node with its children, where it stands in the
    /// queue. Everything that can fail or wait happens before the queue
    /// changes.
    async fn open_arrived(&mut self) -> Result<()> {
        if self.arrived.is_empty() {
            return Ok(());
        }
        let mut fresh = RapidHashSet::new();
        let mut held = RapidHashMap::with_capacity(self.arrived.len());
        // In queue order, so a fault blames the same node on every run.
        for piece in &self.pending {
            let Pending::Read { hash, place: None } = &piece.pending else {
                continue;
            };
            let Some((node, lower)) = self.arrived.get(hash) else {
                continue;
            };
            let firsts = self
                .held_children(*hash, node, lower.as_deref(), &mut fresh)
                .await?;
            held.insert(*hash, firsts);
        }
        let queue = std::mem::take(&mut self.pending);
        self.pending.reserve(queue.len());
        for piece in queue {
            let firsts = match &piece.pending {
                Pending::Read { hash, place: None } => {
                    held.remove(hash).map(|firsts| (*hash, firsts))
                }
                _ => None,
            };
            match firsts {
                Some((hash, firsts)) => {
                    let children = self.children(hash, firsts, piece.closes + 1);
                    self.pending.extend(children);
                }
                None => self.pending.push_back(piece),
            }
        }
        Ok(())
    }

    /// For each child of the arrived node `node`, stored under `parent`, its
    /// hash and the first key of the local subtree it names when the local
    /// tree holds it.
    /// Checks a held child starts above the key before it, and that no child
    /// to read is queued already or named twice among `fresh`.
    async fn held_children(
        &self,
        parent: Hash,
        node: &Node,
        mut lower: Option<&[u8]>,
        fresh: &mut RapidHashSet<Hash>,
    ) -> Result<Vec<(Hash, Option<Vec<u8>>)>> {
        if node.level == 0 {
            return Ok(Vec::new());
        }
        let mut firsts = Vec::with_capacity(node.items.len());
        for item in &node.items {
            let hash = Hash::from_slice(&item.value)?;
            let first = self
                .local
                .first_key_of(&hash, node.level - 1, &item.key)
                .await?;
            match &first {
                Some(first) if lower.is_some_and(|lower| first.as_slice() <= lower) => {
                    return Err(Error::BadRemoteNode {
                        hash,
                        fault: Fault::BelowLower,
                    });
                }
                Some(_) => {}
                None if self.queued.contains(&hash) || !fresh.insert(hash) => {
                    return Err(Error::BadRemoteNode {
                        hash: parent,
                        fault: Fault::Repeated,
                    });
                }
                None => {}
            }
            firsts.push((hash, first));
            lower = Some(&item.key);
        }
        Ok(firsts)
    }

    /// Takes the arrived node `parent` and returns its children as pieces,
    /// `held` giving each child's hash and, when the local tree holds it, its
    /// first key; the last
    /// child closes `closes` opened nodes. Nothing here waits or fails.
    fn children(
        &mut self,
        parent: Hash,
        held: Vec<(Hash, Option<Vec<u8>>)>,
        closes: usize,
    ) -> Vec<Piece> {
        let Some((node, mut lower)) = self.arrived.remove(&parent) else {
            return Vec::new();
        };
        self.queued.remove(&parent);
        self.opened += 1;
        let count = node.items.len();
        let close = move |index: usize| if index + 1 == count { closes } else { 0 };
        if node.level == 0 {
            return node
                .items
                .into_iter()
                .enumerate()
                .map(|(index, item)| Piece {
                    pending: Pending::Entry(item),
                    closes: close(index),
                })
                .collect();
        }
        let level = node.level - 1;
        let mut pieces = Vec::with_capacity(count);
        for (index, (item, (hash, first))) in node.items.into_iter().zip(held).enumerate() {
            let next_lower = Some(item.key.clone());
            let pending = match first {
                Some(first) => Pending::Held {
                    first,
                    last: item.key,
                },
                None => {
                    self.queued.insert(hash);
                    let place = Place {
                        level: Some(level),
                        lower,
                        last: Some(item.key),
                    };
                    Pending::Read {
                        hash,
                        place: Some(place),
                    }
                }
            };
            lower = next_lower;
            pieces.push(Piece {
                pending,
                closes: close(index),
            });
        }
        pieces
    }
}

/// A local entry the peer lacks.
fn only_local(item: &Item) -> Difference {
    Difference {
        key: item.key.clone(),
        left: Some(item.value.clone()),
        right: None,
    }
}
