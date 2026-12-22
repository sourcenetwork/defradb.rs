//! The transactions peers have open: how many each may have, and what ends
//! the ones left behind. The peer that began a transaction is charged for it
//! until it ends, whatever identity it acts as and whichever peer goes on
//! with it. Subject of proofs/tla/P2pRpcTransactions.tla.

use std::sync::Arc;

use query::error::TransactionError;
use rapidhash::RapidHashMap;
use regolith::sync::Atom;

/// The most transactions one peer may have open.
const PER_PEER: usize = 32;
/// The most transactions all peers together may have open.
const IN_ALL: usize = 1024;

/// How many transactions each peer has open.
#[derive(Clone, Default)]
struct Open {
    by_peer: RapidHashMap<Arc<str>, usize>,
    in_all: usize,
}

impl Open {
    fn has_room(&self, peer: &str) -> bool {
        self.in_all < IN_ALL && self.by_peer.get(peer).is_none_or(|open| *open < PER_PEER)
    }

    fn charge(&mut self, peer: &Arc<str>) {
        *self.by_peer.entry(Arc::clone(peer)).or_default() += 1;
        self.in_all += 1;
    }

    fn release(&mut self, peer: &str) {
        let Some(open) = self.by_peer.get_mut(peer) else {
            return;
        };
        *open -= 1;
        if *open == 0 {
            self.by_peer.remove(peer);
        }
        self.in_all -= 1;
    }
}

/// The places peers' transactions take.
pub(super) struct PeerTransactions(Arc<Atom<Open>>);

impl PeerTransactions {
    pub(super) fn new() -> Self {
        Self(Arc::new(Atom::new(Open::default())))
    }

    /// A place for one more transaction of `peer`, held until the returned
    /// lease drops; refused, and counted, when `peer` or all peers together
    /// have as many open as they may.
    pub(super) fn lease(&self, peer: &Arc<str>) -> query::Result<PeerLease> {
        // Looked at first: a peer that keeps asking while full costs no copy.
        let mut granted = self.0.load().has_room(peer);
        if granted {
            self.0.rcu(|open| {
                let mut open = open.clone();
                granted = open.has_room(peer);
                if granted {
                    open.charge(peer);
                }
                open
            });
        }
        if !granted {
            telemetry::record_p2p_rpc_transaction_refused();
            return Err(TransactionError::Operation(format!(
                "too many open transactions over P2P: at most {PER_PEER} per peer and {IN_ALL} in all"
            ))
            .into());
        }
        Ok(PeerLease {
            open: Arc::clone(&self.0),
            peer: Arc::clone(peer),
        })
    }
}

/// One transaction's place. The transaction holds it, so it is given back
/// exactly when that ends, and stays taken while an end puts it back.
pub(crate) struct PeerLease {
    open: Arc<Atom<Open>>,
    peer: Arc<str>,
}

impl Drop for PeerLease {
    fn drop(&mut self) {
        self.open.rcu(|open| {
            let mut open = open.clone();
            open.release(&self.peer);
            open
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::caller::Caller;
    use super::*;
    use crate::txn::owner::{Ending, Owners};

    fn peer(number: usize) -> Arc<str> {
        format!("peer {number}").into()
    }

    fn open(transactions: &PeerTransactions) -> usize {
        transactions.0.load().in_all
    }

    #[test]
    fn a_full_peer_is_refused_alone_until_it_ends_one() {
        let transactions = PeerTransactions::new();
        let refused = telemetry::p2p_rpc_transactions_refused_count();
        let mut held: Vec<PeerLease> = (0..PER_PEER)
            .map(|_| transactions.lease(&peer(1)).unwrap())
            .collect();
        let error = transactions.lease(&peer(1)).err().unwrap();
        assert_eq!(
            error.to_string(),
            "too many open transactions over P2P: at most 32 per peer and 1024 in all"
        );
        assert!(telemetry::p2p_rpc_transactions_refused_count() > refused);
        let other = transactions.lease(&peer(2)).unwrap();
        held.pop();
        held.push(transactions.lease(&peer(1)).unwrap());
        assert!(transactions.lease(&peer(1)).is_err());
        drop((held, other));
        assert_eq!(open(&transactions), 0);
        assert!(transactions.0.load().by_peer.is_empty());
    }

    #[test]
    fn all_peers_together_are_bounded() {
        let transactions = PeerTransactions::new();
        let mut held: Vec<PeerLease> = (0..IN_ALL)
            .map(|number| transactions.lease(&peer(number)).unwrap())
            .collect();
        assert!(transactions.lease(&peer(IN_ALL)).is_err());
        held.pop();
        assert!(transactions.lease(&peer(IN_ALL)).is_ok());
    }

    /// A commit that must confirm something first puts its transaction back:
    /// it is still open, so it still counts, until another end.
    #[test]
    fn a_transaction_put_back_keeps_its_place() {
        let transactions = PeerTransactions::new();
        let pool = workers::Pool::start(workers::Config {
            workers: workers::Workers::Count(1),
            placement: workers::Placement::Unpinned,
            ..workers::Config::default()
        })
        .unwrap();
        let owners: Owners<PeerLease, Caller> = Owners::new(pool);
        let key = Caller::RemotePeer(peer(1));
        workers::block_on(async {
            let lease = transactions.lease(&peer(1)).unwrap();
            let id = owners
                .begin(key.clone(), move |_| async move { Ok::<_, ()>(lease) })
                .await
                .unwrap()
                .unwrap();
            owners
                .finish_unless(id, &key, |held, _| {
                    Box::pin(async move { Ending::Kept(held, ()) })
                })
                .await
                .unwrap();
            assert_eq!(open(&transactions), 1);
            owners
                .finish(id, &key, |held, _| Box::pin(async move { drop(held) }))
                .await
                .unwrap();
            assert_eq!(open(&transactions), 0);
        })
        .unwrap();
    }

    #[test]
    fn peers_racing_for_places_never_pass_the_bound() {
        let transactions = PeerTransactions::new();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let held: Vec<_> = (0..PER_PEER)
                        .filter_map(|_| transactions.lease(&peer(1)).ok())
                        .collect();
                    assert!(open(&transactions) <= PER_PEER);
                    drop(held);
                });
            }
        });
        assert_eq!(open(&transactions), 0);
    }
}
