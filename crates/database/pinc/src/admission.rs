//! Who may connect in, and who may lift a revocation.
//!
//! Two gates. The allowlist answers "may this peer open a
//! connection to us" and is pinc's access hook. The revocation is pinc's own
//! bar (`Endpoint::revoke`), consulted in both directions and before the
//! hook, so a revoked peer is refused whatever the allowlist says. Both live
//! on the endpoint's thread; the facade reaches them through commands.

use std::cell::RefCell;
use std::rc::Rc;

use pinc::{Direction, NodeId};
use rapidhash::RapidHashSet;

use super::config::PincAllowlistConfig;
use p2p::error::{Error, Result};

/// What a caller may do to the admission state, carried down to the change
/// rather than checked before it. Lifting a revocation needs both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionAuthority {
    may_admit: bool,
    may_revoke: bool,
}

impl AdmissionAuthority {
    pub fn new(may_admit: bool, may_revoke: bool) -> Self {
        Self {
            may_admit,
            may_revoke,
        }
    }

    /// May admit a peer, but may not lift a revocation.
    pub fn admit_only() -> Self {
        Self::new(true, false)
    }

    pub fn full() -> Self {
        Self::new(true, true)
    }

    pub(super) fn may_admit(self) -> bool {
        self.may_admit
    }

    pub(super) fn may_revoke(self) -> bool {
        self.may_revoke
    }
}

/// The inbound allowlist: everyone, or only the listed peers. Dials out are
/// never narrowed by it.
#[derive(Clone, Default)]
pub struct Allowlist {
    only: Rc<RefCell<Option<RapidHashSet<NodeId>>>>,
}

/// What a node's allowlist (`net.pinc_allowed_peers`) calls its entries.
const ALLOWLIST_ENTRY: &str = "pinc allowlist entry";

/// The peer an allowlist entry names, or the error that refuses it as an
/// invalid `entry`: the one a start fails with, so a config check can say
/// it first.
fn allowed_peer(id: &str, entry: &'static str) -> crate::Result<NodeId> {
    pinc::node_from_str(&id.trim().to_ascii_lowercase()).map_err(|source| {
        crate::Error::AllowlistEntry {
            entry,
            id: id.to_owned(),
            source,
        }
    })
}

/// Whether `id` is a peer id an allowlist (`net.pinc_allowed_peers`) takes;
/// the error is the message the endpoint's start would fail with.
pub fn check_allowed_peer(id: &str) -> crate::Result<()> {
    allowed_peer(id, ALLOWLIST_ENTRY).map(drop)
}

impl Allowlist {
    pub fn from_config(config: &PincAllowlistConfig) -> Result<Self> {
        Self::parse(config, ALLOWLIST_ENTRY)
    }

    /// The allowlist `config` names; an id that is not a pinc peer id fails
    /// as an invalid `entry`.
    pub(super) fn parse(config: &PincAllowlistConfig, entry: &'static str) -> Result<Self> {
        let only = match config {
            PincAllowlistConfig::AcceptAll => None,
            PincAllowlistConfig::Explicit(ids) => Some(
                ids.iter()
                    .map(|id| {
                        allowed_peer(id, entry).map_err(|e| Error::InvalidConfig(e.to_string()))
                    })
                    .collect::<Result<RapidHashSet<_>>>()?,
            ),
        };
        Ok(Self {
            only: Rc::new(RefCell::new(only)),
        })
    }

    /// Whether the allowlist is explicit and lists `peer`, or accepts all.
    pub fn admits_inbound(&self, peer: &NodeId) -> bool {
        self.only
            .try_borrow()
            .is_ok_and(|only| only.as_ref().is_none_or(|ids| ids.contains(peer)))
    }

    /// Add `peer`; a no-op when everyone is accepted.
    pub fn allow(&self, peer: NodeId) {
        if let Ok(mut only) = self.only.try_borrow_mut() {
            if let Some(ids) = only.as_mut() {
                ids.insert(peer);
            }
        }
    }

    /// How many distinct peers an explicit allowlist lists; `None` when it
    /// accepts all.
    #[cfg(any(test, feature = "hub"))]
    pub(super) fn listed(&self) -> Option<usize> {
        self.only
            .try_borrow()
            .ok()
            .and_then(|only| only.as_ref().map(|ids| ids.len()))
    }

    /// Drop `peer`; whether it was listed.
    pub fn remove(&self, peer: &NodeId) -> bool {
        self.only
            .try_borrow_mut()
            .is_ok_and(|mut only| only.as_mut().is_some_and(|ids| ids.remove(peer)))
    }
}

impl pinc::Admission for Allowlist {
    fn admit(&self, peer: &NodeId, _alpn: &[u8], dir: Direction) -> bool {
        !matches!(dir, Direction::Inbound) || self.admits_inbound(peer)
    }
}
