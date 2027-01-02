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
//! `proofs/lean/ProllyRemoteWalk.lean` proves that a completed run of the
//! abstract walk reports what `diff()` reports, under its store assumptions.
//! It does not cover the page and frontier protocol (the work budget, the
//! reservation, a dropped call) and it does not prove the walk ends; those are
//! modeled in `proofs/tla/ProllyRemoteWalk.tla`.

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
/// returns [`Progress::Page`], so a long run of equal entries yields too. The
/// children of an arrived batch are queued under the same budget, so a batch
/// bigger than one call finishes over the next calls, where it left off.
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

/// A piece in the queue, how many opened nodes it is the last child of (those
/// nodes stop counting against the frontier once it is consumed), and how many
/// opened nodes enclose it: its open path.
struct Piece {
    pending: Pending,
    closes: usize,
    depth: usize,
}

/// Why [`RemoteWalk::advance`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The page is full, the slice of work is spent, or an arrived batch is
    /// only partly open; call again for more.
    Page,
    /// The next difference needs the nodes [`RemoteWalk::wants`] lists.
    Nodes,
    /// Every difference has been reported.
    Done,
}

/// What a walk holds: the peer nodes its frontier bounds, and its queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occupancy {
    /// Peer nodes asked for and not arrived.
    pub asked: usize,
    /// Peer nodes arrived and not opened.
    pub arrived: usize,
    /// Peer nodes opened whose children are still queued.
    pub opened: usize,
    /// How many of the opened nodes enclose the next piece: its open path.
    pub path: usize,
    /// Pieces in the queue.
    pub queued: usize,
}

impl Occupancy {
    /// Every peer node the walk holds: the open path to the next piece, and at
    /// most its frontier of nodes beyond it.
    pub fn held(&self) -> usize {
        self.asked + self.arrived + self.opened
    }
}

/// A diff of the local tree against a peer's tree whose nodes arrive as the
/// walk asks for them. After an error, drop it. An `advance` dropped before it
/// returns loses nothing the walk still owes: the next call picks up where it
/// stopped. The differences the dropped call already appended to `out` are the
/// caller's to keep: the peer entries they cover are consumed, so the next
/// call never reports them again.
pub struct RemoteWalk<'s, S> {
    local: Local<'s, S>,
    pending: VecDeque<Piece>,
    /// Where opening the arrived batch has reached: the index of the piece it
    /// stopped at, while the batch is bigger than one call goes through. The
    /// merge waits for the batch, so no index moves under it.
    opening: Option<usize>,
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

/// What a walk holds, read without waiting on the store.
impl<S> RemoteWalk<'_, S> {
    /// What the walk holds of its frontier, and how much of the queue is left.
    pub fn occupancy(&self) -> Occupancy {
        Occupancy {
            asked: self.asked.len(),
            arrived: self.arrived.len(),
            opened: self.opened,
            path: self.path(),
            queued: self.pending.len(),
        }
    }

    /// How many opened nodes enclose the next piece.
    fn path(&self) -> usize {
        self.pending.front().map_or(0, |piece| piece.depth)
    }

    /// How much of the frontier is spent: every peer node in hand except the
    /// open path to the next piece, which the descent always has. So the walk
    /// holds at most its frontier of nodes beyond that path, and one place of
    /// it stays free for the read the descent ends in.
    fn spare_used(&self) -> usize {
        (self.asked.len() + self.arrived.len() + self.opened).saturating_sub(self.path())
    }

    /// Whether the next piece is a peer subtree nobody has been handed yet.
    fn front_unasked(&self) -> bool {
        matches!(
            self.pending.front(),
            Some(Piece {
                pending: Pending::Read { place: Some(_), .. },
                ..
            })
        )
    }
}

impl<'s, S> RemoteWalk<'s, S>
where
    S: Store,
{
    /// A walk of `local`, read from `store`, against the peer tree under
    /// `remote`. Beyond the open path to the next piece, at most `frontier`
    /// peer nodes are asked for or held at once (asked for and not arrived,
    /// arrived and not opened, or opened with children still queued), and one
    /// of those places stays free for the read the descent ends in.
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
                depth: 0,
            });
            queued.insert(hash);
        }
        let root = if same { None } else { local.root };
        Ok(Self {
            local: Local::new(store, root).await?,
            pending,
            opening: None,
            frontier,
            queued,
            asked: RapidHashMap::new(),
            arrived: RapidHashMap::new(),
            opened: 0,
        })
    }

    /// The peer nodes to ask for now: subtrees not asked for yet, in key
    /// order, as many as the frontier has room for. The open path to the next
    /// piece does not count against it, so a walk of frontier one still
    /// descends level by level, and a sibling never takes the place the
    /// descent needs, because one place always stays free.
    pub fn wants(&mut self) -> Vec<Hash> {
        // One place stays free for the read the descent ends in, so a sibling
        // never takes it; the node the next piece needs itself is asked for
        // even then, or the walk would stop.
        let mut room = self.frontier.get().saturating_sub(self.spare_used() + 1);
        if self.front_unasked() {
            room = room.max(1);
        }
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
    /// a peer node it does not hold yet, the slice of work is spent, or every
    /// difference is out. `left` is the local side and `right` the peer's, as
    /// in [`diff()`](crate::diff()).
    ///
    /// A caller that drops the future before it returns keeps `out`: the
    /// differences appended so far stay in it, and the peer entries they cover
    /// are consumed, so the next call never reports them again. Handing the
    /// same `out` back is what keeps the report whole.
    pub async fn advance(
        &mut self,
        out: &mut Vec<Difference>,
        page: NonZeroUsize,
    ) -> Result<Progress> {
        self.local.settle().await?;
        // Open the arrived batch before the merge goes on, so the next request
        // asks for the next level of every differing subtree at once. A batch
        // bigger than the slice carries on at the next call.
        let mut spent = 0;
        if self.opening.is_some() || (self.asked.is_empty() && !self.arrived.is_empty()) {
            spent = self.open_arrived(SLICE).await?;
            if self.opening.is_some() {
                return Ok(Progress::Page);
            }
        }
        while spent < SLICE {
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
                spent += 1;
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
                    // One node opens whole, so one bigger than what is left of
                    // the slice waits for a call that takes it first. The open
                    // piece counts itself too: `cost` pieces and the one the
                    // loop adds below.
                    let cost = self
                        .arrived
                        .get(hash)
                        .map_or(0, |(node, _)| node.items.len());
                    if spent > 0 && spent + cost + 1 > SLICE {
                        return Ok(Progress::Page);
                    }
                    spent += self.open_at(0).await?;
                }
            }
            spent += 1;
        }
        Ok(Progress::Page)
    }

    /// Replaces the arrived nodes with their children, where they stand in the
    /// queue, in queue order, so a fault blames the same node on every run.
    /// Stops after `budget` pieces, leaving the rest of the batch to the next
    /// call. A node's children queue only once every check and read for them is
    /// done, so a dropped call loses nothing. Returns the pieces it queued.
    ///
    /// A sibling subtree opens only while the frontier still has room for it
    /// beside the open path to the next piece and the read that path ends in,
    /// so a sibling never takes the place the descent needs.
    async fn open_arrived(&mut self, budget: usize) -> Result<usize> {
        let mut spent = 0;
        let mut at = self.opening.unwrap_or(0);
        while spent < budget && at < self.pending.len() {
            let reached = match self.pending.get(at) {
                Some(Piece {
                    pending: Pending::Read { hash, place: None },
                    ..
                }) => self.arrived.get(hash).map(|(node, _)| node.items.len()),
                _ => None,
            };
            let Some(cost) = reached else {
                // A piece the batch cannot open yet still went through the
                // call: it counts against the slice, so a long run of them
                // yields like any other work.
                at += 1;
                spent += 1;
                continue;
            };
            // A sibling's node opens only while the frontier keeps one place
            // free for the read the descent ends in, so a sibling never takes
            // that place.
            if at > 0 && self.spare_used() + 1 >= self.frontier.get() {
                at += 1;
                spent += 1;
                continue;
            }
            // A node opens whole, so one bigger than the budget waits for a
            // call that takes it first.
            if spent > 0 && spent + cost > budget {
                break;
            }
            spent += self.open_at(at).await?.max(1);
            at += 1;
        }
        self.opening = (at < self.pending.len()).then_some(at);
        Ok(spent)
    }

    /// Drops the piece at the front of the queue.
    fn consume(&mut self) {
        if let Some(piece) = self.pending.pop_front() {
            self.opened -= piece.closes;
        }
    }

    /// Replaces the queued piece at `index`, whose node has arrived, with its
    /// children where it stands. Everything that can fail or wait happens
    /// before the queue changes, so a dropped call loses nothing. Returns the
    /// pieces it queued.
    async fn open_at(&mut self, index: usize) -> Result<usize> {
        let Some(Piece {
            pending: Pending::Read { hash, .. },
            ..
        }) = self.pending.get(index)
        else {
            return Ok(0);
        };
        let hash = *hash;
        let held = {
            let Self {
                local,
                queued,
                arrived,
                ..
            } = self;
            let Some((node, lower)) = arrived.get(&hash) else {
                return Ok(0);
            };
            held_children(local, queued, hash, node, lower.as_deref()).await?
        };
        let Some(piece) = self.pending.remove(index) else {
            return Ok(0);
        };
        let children = self.children(hash, held, piece.closes + 1, piece.depth);
        let count = children.len();
        // Turned so the children go in at the front, the queue moves once for
        // the node and not once for each child (`ProllyRemoteWalk`'s
        // `turned_open`).
        self.pending.rotate_left(index);
        self.pending.reserve(count);
        for child in children.into_iter().rev() {
            self.pending.push_front(child);
        }
        self.pending.rotate_right(index);
        Ok(count)
    }

    /// Takes the arrived node `parent` and returns its children as pieces,
    /// `held` giving each child's hash and, when the local tree holds it, its
    /// first key; the last child closes `closes` opened nodes, and every child
    /// sits one level deeper than `depth`. Nothing here waits or fails.
    fn children(
        &mut self,
        parent: Hash,
        held: Vec<(Hash, Option<Vec<u8>>)>,
        closes: usize,
        depth: usize,
    ) -> Vec<Piece> {
        let Some((node, mut lower)) = self.arrived.remove(&parent) else {
            return Vec::new();
        };
        self.queued.remove(&parent);
        self.opened += 1;
        let count = node.items.len();
        let close = move |index: usize| if index + 1 == count { closes } else { 0 };
        let depth = depth + 1;
        if node.level == 0 {
            return node
                .items
                .into_iter()
                .enumerate()
                .map(|(index, item)| Piece {
                    pending: Pending::Entry(item),
                    closes: close(index),
                    depth,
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
                depth,
            });
        }
        pieces
    }
}

/// For each child of the arrived node `node`, stored under `parent`, its hash
/// and the first key of the local subtree it names when the local tree holds
/// it. Checks a held child starts above the key before it, and that no child to
/// read is queued already or named twice among the siblings of `node`.
async fn held_children<S>(
    local: &Local<'_, S>,
    queued: &RapidHashSet<Hash>,
    parent: Hash,
    node: &Node,
    mut lower: Option<&[u8]>,
) -> Result<Vec<(Hash, Option<Vec<u8>>)>>
where
    S: Store,
{
    if node.level == 0 {
        return Ok(Vec::new());
    }
    let mut firsts = Vec::with_capacity(node.items.len());
    let mut fresh = RapidHashSet::new();
    for item in &node.items {
        let hash = Hash::from_slice(&item.value)?;
        let first = local.first_key_of(&hash, node.level - 1, &item.key).await?;
        match &first {
            Some(first) if lower.is_some_and(|lower| first.as_slice() <= lower) => {
                return Err(Error::BadRemoteNode {
                    hash,
                    fault: Fault::BelowLower,
                });
            }
            Some(_) => {}
            None if queued.contains(&hash) || !fresh.insert(hash) => {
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

/// A local entry the peer lacks.
fn only_local(item: &Item) -> Difference {
    Difference {
        key: item.key.clone(),
        left: Some(item.value.clone()),
        right: None,
    }
}
