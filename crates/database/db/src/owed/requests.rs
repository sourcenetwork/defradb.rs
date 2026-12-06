//! The targets asked to drain once the writes that owe them commit.

use std::sync::Arc;

use rapidhash::fast::RandomState;
use rapidhash::{HashSetExt, RapidHashSet};
use regolith::sync::{HopscotchMap, Notify};

use super::Target;
use crate::index::vector::pending::Backlogs;

/// The drains a database owes, shared by every handle of it.
#[derive(Clone)]
pub struct Requests(Arc<Inner>);

struct Inner {
    /// Keyed by target, so it never holds more entries than there are
    /// targets, however many commits ask.
    asked: HopscotchMap<Target, (), RandomState>,
    /// Keyed by collection, so a merge burst queues at most one entry per collection.
    reindexes: HopscotchMap<String, (), RandomState>,
    wake: Notify,
    /// How many writes each deferred vector index holds pending.
    backlogs: Backlogs,
}

impl Default for Requests {
    fn default() -> Self {
        Self(Arc::new(Inner {
            asked: HopscotchMap::with_hasher(RandomState::default()),
            reindexes: HopscotchMap::with_hasher(RandomState::default()),
            wake: Notify::default(),
            backlogs: Backlogs::default(),
        }))
    }
}

impl Requests {
    pub(crate) fn request_reindex(&self, collection_id: String) {
        self.0.reindexes.insert(collection_id, ());
        self.0.wake.notify_one();
    }

    pub(crate) fn take_reindexes(&self) -> Vec<String> {
        self.0
            .reindexes
            .keys()
            .collect::<Vec<_>>()
            .into_iter()
            .filter(|collection_id| self.0.reindexes.remove(collection_id).is_some())
            .collect()
    }

    pub(crate) fn request(&self, target: Target) {
        self.0.asked.insert(target, ());
        self.0.wake.notify_one();
    }

    /// Keeps `target` for a later pass without waking the drain.
    pub(crate) fn defer(&self, target: Target) {
        self.0.asked.insert(target, ());
    }

    /// Waits until a drain is asked for.
    pub(crate) async fn requested(&self) {
        self.0.wake.notified().await;
    }

    /// Every target asked for since the last take. `show` puts them
    /// where they go before they leave, so a status read never misses them.
    pub(crate) fn take<F>(&self, show: F) -> RapidHashSet<Target>
    where
        F: PublishRequestedTargets,
    {
        let targets: RapidHashSet<Target> = self.asked().into_iter().collect();
        show(&targets);
        for target in &targets {
            self.0.asked.remove(target);
        }
        targets
    }

    /// Takes `target` alone, if it was asked for.
    pub(crate) fn take_one(&self, target: Target) -> RapidHashSet<Target> {
        let mut targets = RapidHashSet::new();
        if self.0.asked.remove(&target).is_some() {
            targets.insert(target);
        }
        targets
    }

    /// The targets asked for now, left in place.
    pub(crate) fn asked(&self) -> Vec<Target> {
        self.0.asked.keys().collect()
    }

    /// The pending counts of the deferred vector indexes.
    pub fn backlogs(&self) -> &Backlogs {
        &self.0.backlogs
    }

    /// How many targets wait for a drain.
    pub fn len(&self) -> usize {
        self.0.asked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub(crate) trait PublishRequestedTargets: FnOnce(&RapidHashSet<Target>) {}

impl<F> PublishRequestedTargets for F where F: FnOnce(&RapidHashSet<Target>) + ?Sized {}

#[cfg(test)]
#[path = "../../tests/index/reindex_requests.rs"]
mod reindex_tests;
