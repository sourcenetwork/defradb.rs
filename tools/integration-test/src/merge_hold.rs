//! An app merge validator that holds every replicated merge of one
//! collection until a scenario releases it, for a node started with
//! `holdMerges` (`defra.p2p.shutdown_merges`). It records whether a merge it
//! held ended before its database started to close.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use db::merge::governance::{MergeCandidate, MergeValidator, MergeVerdict, MergeView};
use regolith::sync::{Event, OnceCell};

type Database = db::DB<storage::RegolithStore>;

pub struct MergeHold {
    collection: String,
    /// Set once a merge waits here.
    pub held: Event,
    released: Event,
    verdict: OnceCell<MergeVerdict>,
    /// Held weakly: the database holds the validator.
    database: OnceCell<Weak<Database>>,
    /// Set when a held merge ended with its database open.
    pub ended_open: Event,
    /// Set when a held merge ended once its database started to close.
    pub ended_closing: Event,
}

impl MergeHold {
    pub fn new(collection: String) -> Self {
        Self {
            collection,
            held: Event::new(),
            released: Event::new(),
            verdict: OnceCell::new(),
            database: OnceCell::new(),
            ended_open: Event::new(),
            ended_closing: Event::new(),
        }
    }

    /// The collection whose merges it holds.
    pub fn collection(&self) -> &str {
        &self.collection
    }

    /// The database whose close a held merge's end is told apart from: the
    /// first one the node started with.
    pub fn watch(&self, database: &Arc<Database>) {
        let _ = self.database.set(Arc::downgrade(database));
    }

    /// Set the final verdict for every held and later merge. Repeating that
    /// verdict is harmless; a different verdict cannot replace it.
    pub fn release(&self, verdict: MergeVerdict) -> crate::Result<()> {
        if let Err(attempted) = self.verdict.set(verdict) {
            if self.verdict.get() != Some(&attempted) {
                return Err(crate::Error::operation(
                    "merge hold was already released with a different verdict".to_owned(),
                ));
            }
        }
        self.released.set();
        Ok(())
    }
}

/// A verdict in progress; dropped unanswered with the merge that waits on it.
struct Pending<'hold> {
    hold: &'hold MergeHold,
    answered: bool,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.answered {
            return;
        }
        let closing = self
            .hold
            .database
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|database| database.is_closed());
        match closing {
            true => self.hold.ended_closing.set(),
            false => self.hold.ended_open.set(),
        }
    }
}

#[async_trait]
impl MergeValidator for MergeHold {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        let mut pending = Pending {
            hold: self,
            answered: false,
        };
        self.held.set();
        self.released.wait().await;
        pending.answered = true;
        Ok(self
            .verdict
            .get()
            .expect("release sets the verdict")
            .clone())
    }
}
