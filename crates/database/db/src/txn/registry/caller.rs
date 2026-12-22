//! Who began a transaction, and so may use it.

use std::sync::Arc;

use defra_core::RequestContext;

use super::TxnOwnership;
use crate::txn::owner::OwnerKey;

/// The owner of a transaction. A peer's request never has the key of one made
/// on the node, whatever identity both act as, and neither the other way.
///
/// Modeled by `Key` in `proofs/tla/P2pRpcTransactions.tla`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Caller {
    /// A request on the node: its identity, or nobody for every request of a
    /// [`TxnOwnership::Embedder`] registry.
    Local(Option<String>),
    /// A peer's request that proved an identity, from whichever peer.
    RemoteIdentity(String),
    /// A peer's request without an identity: that peer alone.
    RemotePeer(Arc<str>),
}

impl Caller {
    pub(super) fn of(ownership: TxnOwnership, context: &RequestContext) -> Self {
        let identity = context.identity().map(str::to_owned);
        match (context.remote_peer(), identity, ownership) {
            (Some(_), Some(identity), _) => Self::RemoteIdentity(identity),
            (Some(peer), None, _) => Self::RemotePeer(Arc::clone(peer)),
            (None, identity, TxnOwnership::ByIdentity) => Self::Local(identity),
            (None, _, TxnOwnership::Embedder) => Self::Local(None),
        }
    }
}

impl OwnerKey for Caller {
    fn remote(&self) -> bool {
        !matches!(self, Self::Local(_))
    }
}
