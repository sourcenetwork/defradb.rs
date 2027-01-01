use std::collections::VecDeque;

use rapidhash::RapidHashSet;

use super::{FetchId, PieceKey, ReadId};
use crate::transport::PeerId;

pub(super) const MAX_HOLDERS: usize = 1024;

/// A peer forgotten here costs one more wasted request.
pub(super) const MAX_BAD_PEERS: usize = 1024;

pub(super) struct Read {
    pub(super) missing: RapidHashSet<PieceKey>,
    pub(super) queue: VecDeque<PieceKey>,
    pub(super) running: usize,
}

pub(super) struct Fetch<Request> {
    pub(super) request: Request,
    /// The read whose share of the slots this fetch counts against.
    pub(super) owner: ReadId,
    /// Every read that waits for it, oldest first, the owner included.
    pub(super) readers: Vec<ReadId>,
    pub(super) running: Option<(FetchId, PeerId)>,
    pub(super) failed: RapidHashSet<PeerId>,
    /// Peers whose link ended once before they answered.
    pub(super) lost: RapidHashSet<PeerId>,
}

/// The least busy peer `fetch` may ask; ties go to the holder, then peer order.
/// A peer it lost comes last: it may be gone, and waiting for it takes long.
pub(super) fn pick_peer<Request>(
    peers: &[PeerId],
    loads: &[usize],
    bad_peers: &RapidHashSet<PeerId>,
    fetch: &Fetch<Request>,
    holder: Option<&PeerId>,
) -> Option<PeerId> {
    let mut best: Option<((bool, usize, u8, usize), PeerId)> = None;
    for (index, peer) in peers.iter().enumerate() {
        if bad_peers.contains(peer) || fetch.failed.contains(peer) {
            continue;
        }
        let load = match loads.get(index) {
            Some(load) => *load,
            None => 0,
        };
        let first = if Some(peer) == holder { 0 } else { 1 };
        let rank = (fetch.lost.contains(peer), load, first, index);
        let better = match &best {
            Some((best_rank, _)) => rank < *best_rank,
            None => true,
        };
        if better {
            best = Some((rank, peer.clone()));
        }
    }
    best.map(|(_, peer)| peer)
}
