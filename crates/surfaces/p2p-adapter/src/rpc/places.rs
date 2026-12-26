//! How many long-running operations of one kind a node runs: a few for each
//! peer and a limit in all, where one beyond the limit is refused at once. An
//! operation takes its place before anything reads the store, and gives it
//! back when it ends, whichever way. Client-signing sessions and backups each
//! have their own set of places. Specified, as kinds of stream, by
//! `proofs/tla/P2pRpcStreamCaps.tla`.

use std::sync::Arc;

use p2p::transport::PeerId;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;

/// How many operations each peer runs.
#[derive(Clone, Default)]
struct Running {
    by_peer: RapidHashMap<PeerId, usize>,
    in_all: usize,
}

impl Running {
    fn has_room(&self, peer: &PeerId, per_peer: usize, in_all: usize) -> bool {
        self.in_all < in_all && self.by_peer.get(peer).copied().unwrap_or(0) < per_peer
    }

    fn charge(&mut self, peer: &PeerId) {
        *self.by_peer.entry(peer.clone()).or_default() += 1;
        self.in_all += 1;
    }

    fn release(&mut self, peer: &PeerId) {
        let Some(running) = self.by_peer.get_mut(peer) else {
            return;
        };
        *running -= 1;
        if *running == 0 {
            self.by_peer.remove(peer);
        }
        self.in_all -= 1;
    }
}

/// The places one kind of operation takes.
pub(crate) struct PeerPlaces {
    per_peer: usize,
    in_all: usize,
    running: Arc<Atom<Running>>,
}

impl PeerPlaces {
    /// Places for `per_peer` operations of each peer and `in_all` of all peers
    /// together.
    pub(crate) fn new(per_peer: usize, in_all: usize) -> Self {
        Self {
            per_peer,
            in_all,
            running: Arc::new(Atom::new(Running::default())),
        }
    }

    /// A place for one more operation of `peer`, held until the returned place
    /// drops; `None`, without waiting, when `peer` or all peers together run as
    /// many as they may.
    pub(crate) fn take(&self, peer: &PeerId) -> Option<Place> {
        loop {
            let current = self.running.load();
            if !current.has_room(peer, self.per_peer, self.in_all) {
                return None;
            }
            let mut next = Running::clone(&current);
            next.charge(peer);
            if self.running.compare_and_swap(&current, next).is_ok() {
                return Some(Place {
                    running: Arc::clone(&self.running),
                    peer: peer.clone(),
                });
            }
        }
    }

    /// What a refusal says is the most one peer may run.
    pub(crate) fn per_peer(&self) -> usize {
        self.per_peer
    }

    /// What a refusal says is the most all peers together may run.
    pub(crate) fn in_all(&self) -> usize {
        self.in_all
    }
}

/// One operation's place, given back when the operation ends.
pub(crate) struct Place {
    running: Arc<Atom<Running>>,
    peer: PeerId,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.running.rcu(|running| {
            let mut running = running.clone();
            running.release(&self.peer);
            running
        });
    }
}

#[cfg(test)]
#[path = "places_tests.rs"]
mod tests;
