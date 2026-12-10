//! A transport's hold on its node's method table.

#[cfg(feature = "testing")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    #[cfg(feature = "testing")]
    fail_next_submits: Arc<AtomicUsize>,
    #[cfg(feature = "testing")]
    fail_all_submits: Arc<AtomicBool>,
    #[cfg(feature = "testing")]
    failed_submits: Arc<AtomicUsize>,
}

pub(crate) struct LinkedRpc {
    pub rpc: LocalRpc,
    pub backup: bool,
    #[cfg(feature = "node")]
    pub holder_head: Option<vera_node::HolderHeadQuery>,
}

impl Link {
    pub(crate) fn new(rpc: LocalRpc, backup: bool) -> Self {
        Self::with_target(LinkedRpc {
            rpc,
            backup,
            #[cfg(feature = "node")]
            holder_head: None,
        })
    }

    fn with_target(target: LinkedRpc) -> Self {
        Self {
            rpc: Arc::new(Atom::new(Some(Arc::new(target)))),
            sent: Arc::new(Sent::new()),
            forwarder: Arc::default(),
            #[cfg(feature = "testing")]
            fail_next_submits: Arc::new(AtomicUsize::new(0)),
            #[cfg(feature = "testing")]
            fail_all_submits: Arc::new(AtomicBool::new(false)),
            #[cfg(feature = "testing")]
            failed_submits: Arc::new(AtomicUsize::new(0)),
        }
    }

    #[cfg(feature = "node")]
    pub(crate) fn hosted(node: &vera_node::EmbeddedNode, backup: bool) -> Self {
        Self::with_target(LinkedRpc::hosted(node, backup))
    }

    /// The method table, unless the link is closed.
    pub(crate) fn rpc(&self) -> Option<LocalRpc> {
        self.target().map(|target| target.rpc.clone())
    }

    pub(crate) fn target(&self) -> Option<Arc<LinkedRpc>> {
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
    pub(crate) fn open(&self, node: &vera_node::EmbeddedNode, backup: bool) {
        self.replace_target(LinkedRpc::hosted(node, backup));
    }

    #[cfg(all(feature = "node", test))]
    pub(crate) fn open_local_fixture(&self, rpc: &LocalRpc, backup: bool) {
        self.replace_target(LinkedRpc {
            rpc: rpc.clone(),
            backup,
            holder_head: None,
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

    /// Fail the next `count` native submission RPCs on transports sharing
    /// this link with a transient unavailability error.
    #[cfg(feature = "testing")]
    pub(crate) fn fail_next_submissions(&self, count: usize) {
        self.fail_next_submits.store(count, Ordering::SeqCst);
    }

    /// While `fail` is true, fail every native submission RPC on transports
    /// sharing this link with a transient unavailability error.
    #[cfg(feature = "testing")]
    pub(crate) fn fail_submissions(&self, fail: bool) {
        self.fail_all_submits.store(fail, Ordering::SeqCst);
    }

    /// How many native submission RPCs have failed due to injected faults on
    /// this link.
    #[cfg(feature = "testing")]
    pub(crate) fn failed_submissions(&self) -> usize {
        self.failed_submits.load(Ordering::SeqCst)
    }

    /// Consume one injected submission failure if any remain or while
    /// continuous failure injection is active.
    #[cfg(feature = "testing")]
    pub(crate) fn take_submit_failure(&self) -> bool {
        let should_fail = self.fail_all_submits.load(Ordering::SeqCst)
            || self
                .fail_next_submits
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
        if should_fail {
            self.failed_submits.fetch_add(1, Ordering::SeqCst);
        }
        should_fail
    }
}

#[cfg(feature = "node")]
impl LinkedRpc {
    fn hosted(node: &vera_node::EmbeddedNode, backup: bool) -> Self {
        Self {
            rpc: node.rpc().clone(),
            backup,
            holder_head: backup.then(|| node.holder_head_query()),
        }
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
