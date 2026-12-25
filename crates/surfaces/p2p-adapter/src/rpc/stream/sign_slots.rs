//! How many client-signing sessions a node runs: a few for each peer and a
//! limit in all, as over HTTP, where a session beyond the limit is refused at
//! once. A session takes its place before any check reads the store, and gives
//! it back when it ends, whichever way. Specified, as a kind of stream, by
//! `proofs/tla/P2pRpcStreamCaps.tla`.

use std::sync::Arc;

use p2p::transport::PeerId;
use query::txn::WriteOutcome;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;

use crate::rpc::frame::Failure;

/// The most sessions one peer may run at once.
const PER_PEER: usize = 4;
/// The most sessions all peers together may run at once: the HTTP surface's.
const IN_ALL: usize = 32;

/// What a session past a limit is told, as over HTTP.
const FULL: &str = "client signing capacity reached";

/// How many sessions each peer runs.
#[derive(Clone, Default)]
struct Running {
    by_peer: RapidHashMap<PeerId, usize>,
    in_all: usize,
}

impl Running {
    fn has_room(&self, peer: &PeerId) -> bool {
        self.in_all < IN_ALL
            && self
                .by_peer
                .get(peer)
                .is_none_or(|running| *running < PER_PEER)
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

/// The places client-signing sessions take.
#[derive(Default)]
pub(crate) struct SigningSlots(Arc<Atom<Running>>);

impl SigningSlots {
    /// A place for one more session of `peer`, held until the returned place
    /// drops; refused without waiting when `peer` or all peers together run as
    /// many as they may, which is counted as any stream refused for its bounds.
    /// A refused write did not happen.
    pub(super) fn take(&self, peer: &PeerId) -> Result<SigningSlot, Failure> {
        loop {
            let current = self.0.load();
            if !current.has_room(peer) {
                telemetry::record_p2p_rpc_stream_refused();
                return Err(Failure {
                    outcome: Some(WriteOutcome::Aborted),
                    ..Failure::new(503, FULL)
                });
            }
            let mut next = Running::clone(&current);
            next.charge(peer);
            if self.0.compare_and_swap(&current, next).is_ok() {
                return Ok(SigningSlot {
                    running: Arc::clone(&self.0),
                    peer: peer.clone(),
                });
            }
        }
    }
}

/// One session's place, given back when the session ends.
pub(super) struct SigningSlot {
    running: Arc<Atom<Running>>,
    peer: PeerId,
}

impl Drop for SigningSlot {
    fn drop(&mut self) {
        self.running.rcu(|running| {
            let mut running = running.clone();
            running.release(&self.peer);
            running
        });
    }
}

#[cfg(test)]
#[path = "sign_slots_tests.rs"]
mod tests;
