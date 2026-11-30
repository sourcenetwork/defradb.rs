//! The peers a deliberate `DisconnectPeers` keeps away, on both sides (#3510).
//!
//! The node that disconnects a peer *blocks* it: pinc's access hook refuses
//! every session with it, dialed by either side, until this node connects to
//! it explicitly or names it in a replicator. The node it hung up on reads the
//! close code and keeps the other *quiet*: its own discovery dials (peer
//! exchange, retries) are refused, but it still accepts the other's dial,
//! which is how a lifted disconnect comes back. A drop, a timeout or a restart
//! changes neither set, and both live in memory, so a restart forgets them.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use pinc::{Direction, NodeId};
use rapidhash::{HashMapExt, RapidHashMap};
use tracing::warn;

use super::admission::Allowlist;
use crate::transport::DisconnectGateSnapshot;

/// The most peers each set keeps. The blocked set is fed by an operator and
/// the quiet set by peers' close codes; past it the oldest peer leaves the
/// set and may be dialed again.
pub const MAX_GATED_PEERS: usize = 4096;

/// A bounded set of peers, oldest evicted first. Each insert takes a number;
/// the queue holds `(peer, number)` and a removed peer leaves its entry
/// behind, stale, so removal is O(1). Only live peers count against the
/// capacity: a stale entry is skipped when it reaches the front, and the
/// queue drops every stale entry once it holds twice the capacity
/// (proofs/lean/DisconnectGate.lean).
#[derive(Debug)]
pub(super) struct PeerFifo {
    latest: RapidHashMap<NodeId, u64>,
    order: VecDeque<(NodeId, u64)>,
    next: u64,
    capacity: usize,
    evicted: u64,
}

impl PeerFifo {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            latest: RapidHashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            next: 0,
            capacity,
            evicted: 0,
        }
    }

    /// Add `peer`. Past the capacity the oldest live peer leaves the set;
    /// the caller tells pinc to forget its cached answer for it.
    pub(super) fn insert(&mut self, peer: NodeId) -> Insert {
        if self.latest.contains_key(&peer) {
            return Insert {
                added: false,
                evicted: None,
            };
        }
        let number = self.next;
        self.next += 1;
        self.latest.insert(peer, number);
        self.order.push_back((peer, number));
        let mut evicted = None;
        if self.latest.len() > self.capacity {
            while let Some((oldest, number)) = self.order.pop_front() {
                // Only the entry the peer's latest insert made removes it: a
                // stale entry left by `remove` must not drop a later insert.
                if self.latest.get(&oldest) == Some(&number) {
                    self.latest.remove(&oldest);
                    self.evicted += 1;
                    warn!(
                        peer_id = %super::addr::node_to_peer_id(&oldest),
                        evicted = self.evicted,
                        "pinc disconnect table full: the oldest peer may be dialed again"
                    );
                    evicted = Some(oldest);
                    break;
                }
            }
        }
        if self.order.len() > 2 * self.capacity {
            let latest = &self.latest;
            self.order
                .retain(|(peer, number)| latest.get(peer) == Some(number));
        }
        Insert {
            added: true,
            evicted,
        }
    }

    /// Drop `peer`; whether it was present.
    pub(super) fn remove(&mut self, peer: &NodeId) -> bool {
        self.latest.remove(peer).is_some()
    }

    pub(super) fn contains(&self, peer: &NodeId) -> bool {
        self.latest.contains_key(peer)
    }

    pub(super) fn len(&self) -> usize {
        self.latest.len()
    }

    pub(super) fn evicted(&self) -> u64 {
        self.evicted
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        self.order.len()
    }
}

/// What a [`PeerFifo::insert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Insert {
    /// The peer was not in the set before.
    pub(super) added: bool,
    /// The oldest live peer, dropped because the set was full.
    pub(super) evicted: Option<NodeId>,
}

#[derive(Debug)]
struct Sets {
    blocked: PeerFifo,
    quiet: PeerFifo,
}

/// The two sets, shared by the endpoint's node and pinc's access hook on the
/// endpoint's one thread. No borrow is held across an await or a call into
/// the endpoint, so the hook never finds them borrowed.
#[derive(Clone)]
pub struct DisconnectGate {
    sets: Rc<RefCell<Sets>>,
}

impl Default for DisconnectGate {
    fn default() -> Self {
        Self::with_capacity(MAX_GATED_PEERS)
    }
}

impl DisconnectGate {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            sets: Rc::new(RefCell::new(Sets {
                blocked: PeerFifo::with_capacity(capacity),
                quiet: PeerFifo::with_capacity(capacity),
            })),
        }
    }

    /// This node disconnected `peer` on purpose. The peer the full set
    /// evicted for it, if any.
    pub(super) fn block(&self, peer: NodeId) -> Option<NodeId> {
        self.sets.borrow_mut().blocked.insert(peer).evicted
    }

    /// `peer` disconnected this node on purpose.
    pub(super) fn quiet(&self, peer: NodeId) -> Insert {
        self.sets.borrow_mut().quiet.insert(peer)
    }

    /// An explicit connect or a replicator named `peer`: it is neither
    /// blocked nor quiet any more. Whether anything changed.
    pub(super) fn lift(&self, peer: &NodeId) -> bool {
        let mut sets = self.sets.borrow_mut();
        let blocked = sets.blocked.remove(peer);
        let quiet = sets.quiet.remove(peer);
        blocked || quiet
    }

    /// `peer` dialed this node: it lifted its own disconnect. Whether it was
    /// quiet.
    pub(super) fn clear_quiet(&self, peer: &NodeId) -> bool {
        self.sets.borrow_mut().quiet.remove(peer)
    }

    /// Whether this node may dial `peer` without an explicit caller.
    pub(super) fn may_dial(&self, peer: &NodeId) -> bool {
        let sets = self.sets.borrow();
        !sets.blocked.contains(peer) && !sets.quiet.contains(peer)
    }

    /// The access hook's part: a blocked peer is refused whichever way the
    /// session goes, a quiet one only on this node's own dials. Found
    /// borrowed, which nothing does, the peer is refused, as the allowlist
    /// does.
    fn admits(&self, peer: &NodeId, dir: Direction) -> bool {
        self.sets.try_borrow().is_ok_and(|sets| {
            !sets.blocked.contains(peer)
                && !(matches!(dir, Direction::Outbound) && sets.quiet.contains(peer))
        })
    }

    pub(super) fn snapshot(&self) -> DisconnectGateSnapshot {
        let sets = self.sets.borrow();
        DisconnectGateSnapshot {
            blocked: sets.blocked.len(),
            quiet: sets.quiet.len(),
            capacity: sets.blocked.capacity,
            blocked_evicted_total: sets.blocked.evicted(),
            quiet_evicted_total: sets.quiet.evicted(),
        }
    }
}

/// pinc's access hook: the disconnect gate, then the inbound allowlist.
#[derive(Clone)]
pub(super) struct PincAdmission {
    pub(super) allowlist: Allowlist,
    pub(super) gate: DisconnectGate,
}

impl pinc::Admission for PincAdmission {
    fn admit(&self, peer: &NodeId, alpn: &[u8], dir: Direction) -> bool {
        self.gate.admits(peer, dir) && pinc::Admission::admit(&self.allowlist, peer, alpn, dir)
    }
}
