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
    rpc: Arc<Atom<Option<Arc<LinkedRpc>>>>,
    sent: Arc<Sent>,
    forwarder: Arc<OnceCell<Arc<dyn SubmissionForwarder>>>,
}

pub(crate) struct LinkedRpc {
    pub rpc: LocalRpc,
    pub backup: bool,
    #[cfg(feature = "node")]
    retirement: Option<vera_node::RetirementWatch>,
    #[cfg(all(feature = "node", test))]
    retirement_fixture: Option<vera_node::PlannedVoterRetirement>,
}

impl Link {
    pub(crate) fn new(rpc: LocalRpc, backup: bool) -> Self {
        Self::with_target(LinkedRpc {
            rpc,
            backup,
            #[cfg(feature = "node")]
            retirement: None,
            #[cfg(all(feature = "node", test))]
            retirement_fixture: None,
        })
    }

    fn with_target(target: LinkedRpc) -> Self {
        Self {
            rpc: Arc::new(Atom::new(Some(Arc::new(target)))),
            sent: Arc::new(Sent::new()),
            forwarder: Arc::default(),
        }
    }

    #[cfg(feature = "node")]
    pub(crate) fn hosted(node: &vera_node::EmbeddedNode, backup: bool) -> Self {
        Self::with_target(LinkedRpc::hosted(node, backup))
    }

    #[cfg(feature = "node")]
    pub(crate) fn retirement_watch(&self) -> Option<vera_node::RetirementWatch> {
        self.rpc.load_clone()?.retirement.clone()
    }

    #[cfg(feature = "node")]
    pub(crate) fn planned_retirement(&self) -> Option<vera_node::PlannedVoterRetirement> {
        self.rpc.load_clone()?.planned_retirement()
    }

    #[cfg(all(feature = "node", test))]
    pub(crate) fn retire_fixture(&self, retirement: vera_node::PlannedVoterRetirement) {
        self.rpc.rcu(|current| {
            current.as_ref().map(|target| {
                Arc::new(LinkedRpc {
                    rpc: target.rpc.clone(),
                    backup: target.backup,
                    retirement: target.retirement.clone(),
                    retirement_fixture: Some(retirement),
                })
            })
        });
    }

    /// The method table, unless the link is closed.
    pub(crate) fn rpc(&self) -> Option<LocalRpc> {
        self.target().map(|target| target.rpc.clone())
    }

    pub(crate) fn target(&self) -> Option<Arc<LinkedRpc>> {
        let target = self.rpc.load_clone()?;
        #[cfg(feature = "node")]
        if target.planned_retirement().is_some() {
            return None;
        }
        Some(target)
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
    pub(crate) fn open(&self, node: &vera_node::EmbeddedNode, backup: bool) {
        self.replace_target(LinkedRpc::hosted(node, backup));
    }

    #[cfg(all(feature = "node", test))]
    pub(crate) fn open_local_fixture(&self, rpc: &LocalRpc, backup: bool) {
        self.replace_target(LinkedRpc {
            rpc: rpc.clone(),
            backup,
            retirement: None,
            retirement_fixture: None,
        });
    }

    #[cfg(feature = "node")]
    fn replace_target(&self, target: LinkedRpc) {
        let target = Arc::new(target);
        self.rpc
            .rcu(|current| current.as_ref().map(|_| target.clone()));
    }

    #[cfg(feature = "node")]
    pub(crate) fn close(&self) {
        self.rpc.store(None);
        self.sent.clear();
    }
}

#[cfg(feature = "node")]
impl LinkedRpc {
    fn hosted(node: &vera_node::EmbeddedNode, backup: bool) -> Self {
        Self {
            rpc: node.rpc().clone(),
            backup,
            retirement: Some(node.retirement_watch()),
            #[cfg(test)]
            retirement_fixture: None,
        }
    }

    fn planned_retirement(&self) -> Option<vera_node::PlannedVoterRetirement> {
        #[cfg(test)]
        if self.retirement_fixture.is_some() {
            return self.retirement_fixture;
        }
        self.retirement.as_ref()?.current()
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
