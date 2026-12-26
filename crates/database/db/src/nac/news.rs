//! Telling, once, that a write to node access control committed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::ZanzibarStore;

use super::edge::EdgeGrants;
use super::{Error, NacWatch};

/// The news of one write. The write's own transaction tells it as the commit
/// lands, so a caller that drops the write cannot lose it; the caller tells it
/// too, for a store with no transaction to tell from.
#[derive(Clone)]
pub(super) struct News {
    edge: Arc<EdgeGrants>,
    watch: Option<NacWatch>,
    told: Arc<AtomicBool>,
}

impl News {
    pub(super) fn new(edge: Arc<EdgeGrants>, watch: Option<NacWatch>) -> Self {
        Self {
            edge,
            watch,
            told: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Leaves the news with the transaction `store` is bound to.
    pub(super) async fn owe(&self, store: &dyn ZanzibarStore, went_off: bool) -> crate::Result<()> {
        let news = self.clone();
        store
            .on_commit(Box::new(move || news.tell(went_off)))
            .await
            .map_err(|error| Error::Acp(error.to_string()).into())
    }

    /// Tells listeners, raising the count first if node access control went
    /// off. The edge snapshot from before the change goes first, so whoever
    /// looks after the news reads the committed state.
    pub(super) fn tell(&self, went_off: bool) {
        let Some(watch) = &self.watch else {
            return;
        };
        if !self.told.swap(true, Ordering::SeqCst) {
            self.edge.withdraw();
            watch.tell(went_off);
        }
    }
}
