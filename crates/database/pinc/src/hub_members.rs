//! Who a hub admits: the members it lists, or every peer when it is open.
//!
//! One answer serves both of the hub's gates. Its endpoint asks for every
//! session, a member's hub session included, and for the origin of every
//! topic message; its relay role asks for every carrier. A peer the hub does
//! not list holds no session, so it neither subscribes, publishes nor
//! reaches another member through the relay. Modeled in
//! `proofs/tla/HubAdmission.tla`.
//!
//! Each refusal is counted, per peer, for up to [`MAX_COUNTED_PEERS`] peers;
//! a peer past that bound is counted only in the total of uncounted
//! refusals. [`HubRefusals`] reads the counts, for `defradb hub
//! --diagnostics`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use pinc::{Direction, NodeId};
use regolith::sync::HopscotchMap;
use tracing::debug;

use super::addr::node_to_peer_id;
use super::admission::Allowlist;
use super::config::PincAllowlistConfig;
use p2p::error::Result;

/// Peers whose refusals are counted one by one. Refusals of any later peer
/// are counted together, in [`HubRefusals::uncounted`]. Nothing is evicted:
/// a counted peer stays counted while the hub runs.
pub const MAX_COUNTED_PEERS: usize = 1024;

/// The hub's members, asked on the hub's own thread, and the refusals of
/// the peers it does not list.
#[derive(Clone)]
pub(super) struct HubMembers {
    members: Allowlist,
    refusals: HubRefusals,
}

/// How often a hub refused each peer it does not list: once per check pinc
/// asks, which is several per refused session (each protocol and direction)
/// and again on each redial. A clone reads the counts of the hub it was
/// given to in [`HubConfig::refusals`](super::HubConfig).
#[derive(Clone, Default)]
pub struct HubRefusals(Arc<Refusals>);

struct Refusals {
    peers: HopscotchMap<NodeId, Arc<AtomicU64>, rapidhash::fast::RandomState>,
    uncounted: AtomicU64,
}

impl Default for Refusals {
    fn default() -> Self {
        Self {
            peers: HopscotchMap::with_hasher(rapidhash::fast::RandomState::default()),
            uncounted: AtomicU64::new(0),
        }
    }
}

impl HubRefusals {
    /// Counts a refusal of `peer`, or of an uncounted peer once
    /// [`MAX_COUNTED_PEERS`] peers are counted.
    fn record(&self, peer: &NodeId) {
        let refusals = &self.0;
        let count = match refusals.peers.get(peer) {
            Some(count) => count,
            None if refusals.peers.len() >= MAX_COUNTED_PEERS => {
                refusals.uncounted.fetch_add(1, Ordering::Relaxed);
                return;
            }
            None => refusals.peers.get_or_insert(*peer, Arc::default()),
        };
        count.fetch_add(1, Ordering::Relaxed);
    }

    /// Each counted peer's refusals, by peer id.
    pub fn counts(&self) -> BTreeMap<String, u64> {
        self.0
            .peers
            .iter()
            .map(|(peer, count)| {
                (
                    node_to_peer_id(&peer).to_string(),
                    count.load(Ordering::Relaxed),
                )
            })
            .collect()
    }

    /// The refusals of the peers past [`MAX_COUNTED_PEERS`], together.
    pub fn uncounted(&self) -> u64 {
        self.0.uncounted.load(Ordering::Relaxed)
    }

    /// How often `peer` was refused, if it is counted.
    #[cfg(test)]
    fn of(&self, peer: &NodeId) -> Option<u64> {
        self.0
            .peers
            .get(peer)
            .map(|count| count.load(Ordering::Relaxed))
    }
}

/// How many distinct peers a hub given `config` admits, read as the hub
/// reads them, so ids naming one peer (in another case, or padded) count
/// once; `None` for an open hub. Fails as [`HubMembers::from_config`] does.
pub fn hub_member_count(config: &PincAllowlistConfig) -> Result<Option<usize>> {
    Allowlist::parse(config, "pinc hub member").map(|members| members.listed())
}

impl HubMembers {
    /// The members `config` lists, counting refusals in `refusals`; an id
    /// that is not a pinc peer id fails with
    /// `invalid configuration: invalid pinc hub member <id>: ..`.
    pub(super) fn from_config(config: &PincAllowlistConfig, refusals: HubRefusals) -> Result<Self> {
        Allowlist::parse(config, "pinc hub member").map(|members| Self { members, refusals })
    }

    /// Whether `peer` is listed, or the hub is open. The hub dials nobody,
    /// so the direction never widens the answer. A refusal is counted.
    fn admits(&self, peer: &NodeId) -> bool {
        let admitted = self.members.admits_inbound(peer);
        if !admitted {
            self.refusals.record(peer);
            let peer_id = node_to_peer_id(peer);
            debug!(%peer_id, "pinc hub refused a peer that is not a member");
        }
        admitted
    }
}

impl pinc::Admission for HubMembers {
    fn admit(&self, peer: &NodeId, _alpn: &[u8], _dir: Direction) -> bool {
        self.admits(peer)
    }
}

impl pinc::relay::Access for HubMembers {
    fn admit(&mut self, node: &NodeId) -> bool {
        self.admits(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(n: u32) -> NodeId {
        let mut seed = [7u8; 32];
        seed[..4].copy_from_slice(&n.to_le_bytes());
        pinc::Identity::from_seed(&seed).unwrap().node_id()
    }

    /// A closed hub counts each refusal of a peer it does not list, and none
    /// of a member.
    #[test]
    fn a_refused_peer_is_counted_and_a_member_is_not() {
        let member = node(1);
        let stranger = node(2);
        let config = PincAllowlistConfig::Explicit(
            [node_to_peer_id(&member).to_string()].into_iter().collect(),
        );
        let hub = HubMembers::from_config(&config, HubRefusals::default()).unwrap();
        assert!(hub.admits(&member));
        assert!(!hub.admits(&stranger));
        assert!(!hub.admits(&stranger));
        assert_eq!(hub.refusals.of(&stranger), Some(2));
        assert_eq!(hub.refusals.of(&member), None);
        assert_eq!(
            hub.refusals.counts(),
            [(node_to_peer_id(&stranger).to_string(), 2)]
                .into_iter()
                .collect()
        );
    }

    /// With the table full, a new peer is still refused, counted only in the
    /// uncounted total, and the counted peers keep their counts.
    #[test]
    fn a_full_table_counts_a_new_peer_as_uncounted() {
        let hub = HubMembers::from_config(
            &PincAllowlistConfig::Explicit(Default::default()),
            HubRefusals::default(),
        )
        .unwrap();
        for n in 0..MAX_COUNTED_PEERS as u32 {
            assert!(!hub.admits(&node(n)));
        }
        assert_eq!(hub.refusals.counts().len(), MAX_COUNTED_PEERS);
        let late = node(MAX_COUNTED_PEERS as u32);
        assert!(!hub.admits(&late));
        assert_eq!(hub.refusals.of(&late), None);
        assert_eq!(hub.refusals.uncounted(), 1);
        assert_eq!(hub.refusals.counts().len(), MAX_COUNTED_PEERS);
        assert!(!hub.admits(&node(0)));
        assert_eq!(hub.refusals.of(&node(0)), Some(2));
    }
}
