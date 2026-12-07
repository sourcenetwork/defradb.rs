//! A transport's hold on its node's method table.

use std::sync::Arc;

use regolith::sync::{Atom, OnceCell};
use vera_jsonrpc::LocalRpc;

use crate::sent::Sent;
use crate::SubmissionForwarder;

/// The method table of one node, until that node's host lets go of it.
///
/// The table keeps the node's state alive, and with it the lock on the
/// node's directory. A provider can outlive the node it was built for, so
/// the host that stops the node closes the link: every transport sharing
/// it then refuses its calls, and the directory is free for the next node.
/// A closed link stays closed: a switch that ends after the close does not
/// open it again (proofs/tla/EmbeddedVeraSwitch.tla, LinkShuts).
///
/// The link also keeps the node each submission went to ([`Sent`]), for
/// every transport sharing it: a node a switch replaced is no longer the
/// one the link reaches.
#[derive(Clone)]
pub(crate) struct Link {
    rpc: Arc<Atom<Option<LocalRpc>>>,
    sent: Arc<Sent>,
    forwarder: Arc<OnceCell<Arc<dyn SubmissionForwarder>>>,
}

impl Link {
    pub(crate) fn new(rpc: LocalRpc) -> Self {
        Self {
            rpc: Arc::new(Atom::new(Some(rpc))),
            sent: Arc::new(Sent::new()),
            forwarder: Arc::default(),
        }
    }

    /// The method table, unless the link is closed.
    pub(crate) fn rpc(&self) -> Option<LocalRpc> {
        self.rpc.load_clone()
    }

    /// The node each submission sent through the link went to.
    pub(crate) fn sent(&self) -> &Sent {
        &self.sent
    }

    pub(crate) fn forwarder(&self) -> Option<&dyn SubmissionForwarder> {
        self.forwarder.get().map(Arc::as_ref)
    }

    #[cfg(feature = "node")]
    pub(crate) fn set_forwarder(&self, forwarder: Arc<dyn SubmissionForwarder>) -> bool {
        self.forwarder.set(forwarder).is_ok()
    }

    /// Points every transport sharing the link at `rpc`, the method table of
    /// the node that replaced this one, unless the link is closed.
    #[cfg(feature = "node")]
    pub(crate) fn open(&self, rpc: &LocalRpc) {
        self.rpc
            .rcu(|current| current.as_ref().map(|_| rpc.clone()));
    }

    #[cfg(feature = "node")]
    pub(crate) fn close(&self) {
        self.rpc.store(None);
        self.sent.clear();
    }
}

impl std::fmt::Debug for Link {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Link")
            .field("open", &self.rpc().is_some())
            .finish()
    }
}
