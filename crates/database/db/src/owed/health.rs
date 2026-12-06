//! What the drain task remembers about each target between passes: failures,
//! items carried forward, the next page size and the retry timer.

use rapidhash::{RapidHashMap, RapidHashSet};

use super::status::View;
use super::turn::TurnReport;
use super::{PageSize, Target};

#[derive(Default)]
pub(crate) struct Health {
    targets: RapidHashMap<Target, State>,
}

#[derive(Default)]
struct State {
    /// Failed turns in a row.
    failures: u32,
    /// Failed tries in a row of each item a turn carried forward.
    items: RapidHashMap<u64, u32>,
    size: PageSize,
    /// Retries armed since the target last ran clean: the backoff level.
    retries: u32,
    /// Whether a retry timer is pending. A pending one is never pushed back,
    /// so steady requests cannot hold a retry off.
    armed: bool,
    /// Which timer is current, so a stale one does nothing.
    generation: u32,
    last_error: Option<String>,
}

impl State {
    fn clean(&self) -> bool {
        self.failures == 0 && self.items.is_empty()
    }

    fn idle(&self) -> bool {
        self.clean() && self.size == PageSize::default() && !self.armed
    }
}

/// A retry timer to start: when it fires, a pass retries the target.
pub(crate) struct Arm {
    pub(crate) target: Target,
    pub(crate) generation: u32,
    /// Retries armed in a row, for the backoff.
    pub(crate) level: u32,
}

impl Health {
    /// Whether the target's last turn failed. Requests leave it to its retry
    /// or the sweep, so it does not fail again on every request.
    pub(crate) fn backing_off(&self, target: Target) -> bool {
        self.targets
            .get(&target)
            .is_some_and(|state| state.failures > 0)
    }

    pub(crate) fn size(&self, target: Target) -> PageSize {
        self.targets
            .get(&target)
            .map(|state| state.size)
            .unwrap_or_default()
    }

    /// The items a turn carries forward untried. A sweep or a retry tries them all.
    pub(crate) fn stuck(&self, target: Target, all: bool) -> RapidHashSet<u64> {
        match self.targets.get(&target) {
            Some(state) if !all => state.items.keys().copied().collect(),
            _ => RapidHashSet::default(),
        }
    }

    /// The items that failed before, which a turn asks after the others. A pass
    /// that skips them leaves them out: they are not asked at all then.
    pub(crate) fn retried(&self, target: Target, all: bool) -> RapidHashSet<u64> {
        match self.targets.get(&target) {
            Some(state) if all => state.items.keys().copied().collect(),
            _ => RapidHashSet::default(),
        }
    }

    /// Notes a failed turn, warning on the first failure and then each time
    /// the count doubles, so a stuck target does not flood the log.
    pub(crate) fn failed(&mut self, label: &str, target: Target, error: String) {
        let state = self.targets.entry(target).or_default();
        state.failures += 1;
        state.size = PageSize::default();
        if state.failures.is_power_of_two() {
            tracing::warn!(
                kind = target.kind,
                target = %label,
                collection_short_id = target.collection_short_id,
                id = target.id,
                failures = state.failures,
                %error,
                "owed work failed; it is retried after a backoff"
            );
        }
        state.last_error = Some(error);
    }

    /// Notes what a turn did with each item, and its failure if it broke.
    pub(crate) fn turned(&mut self, label: &str, target: Target, report: &TurnReport<String>) {
        self.items(label, target, report);
        match &report.broke {
            Some(error) => self.failed(label, target, error.clone()),
            None => self.ran(label, target, report),
        }
    }

    /// Notes the items a turn's pages committed or left owed.
    fn items(&mut self, label: &str, target: Target, report: &TurnReport<String>) {
        let state = self.targets.entry(target).or_default();
        for item in &report.moved {
            if let Some(count) = state.items.remove(item) {
                tracing::info!(
                    kind = target.kind,
                    target = %label,
                    item,
                    failures = count,
                    "owed work on the item runs again"
                );
            }
        }
        for (item, error) in &report.failed {
            let count = state.items.entry(*item).or_insert(0);
            *count += 1;
            if count.is_power_of_two() {
                tracing::warn!(
                    kind = target.kind,
                    target = %label,
                    collection_short_id = target.collection_short_id,
                    id = target.id,
                    failures = *count,
                    %error,
                    "owed work left an item owed; it is retried after a backoff"
                );
            }
        }
        // Someone else did them: nothing is owed.
        if report.emptied {
            state.items.clear();
        }
    }

    /// Notes a turn that ran to its end.
    fn ran(&mut self, label: &str, target: Target, report: &TurnReport<String>) {
        let state = self.targets.entry(target).or_default();
        if state.failures > 0 {
            tracing::info!(
                kind = target.kind,
                target = %label,
                failures = state.failures,
                "owed work runs again"
            );
            state.failures = 0;
        }
        state.size = report.size;
        if let Some((_, error)) = report.failed.first() {
            state.last_error = Some(error.clone());
        } else if state.items.is_empty() {
            state.last_error = None;
        }
        if state.clean() {
            state.retries = 0;
        }
    }

    /// A retry timer for a target left failing, unless one is pending.
    pub(crate) fn arm(&mut self, target: Target) -> Option<Arm> {
        let state = self.targets.get_mut(&target)?;
        if state.clean() || state.armed {
            return None;
        }
        state.armed = true;
        state.retries += 1;
        state.generation = state.generation.wrapping_add(1);
        Some(Arm {
            target,
            generation: state.generation,
            level: state.retries,
        })
    }

    /// Whether the timer of `generation` is the target's current one. It
    /// is spent either way.
    pub(crate) fn fired(&mut self, target: Target, generation: u32) -> bool {
        match self.targets.get_mut(&target) {
            Some(state) if state.armed && state.generation == generation => {
                state.armed = false;
                true
            }
            _ => false,
        }
    }

    /// Forgets a target with nothing left to remember.
    pub(crate) fn tidy(&mut self, target: Target) {
        if self.targets.get(&target).is_some_and(State::idle) {
            self.targets.remove(&target);
        }
    }

    /// Forgets the targets of `kind` that are not in `listed`, and returns them.
    pub(crate) fn forget_absent(
        &mut self,
        kind: &str,
        listed: &RapidHashSet<Target>,
    ) -> Vec<Target> {
        let absent: Vec<Target> = self
            .targets
            .keys()
            .filter(|target| target.kind == kind && !listed.contains(target))
            .copied()
            .collect();
        for target in &absent {
            self.targets.remove(target);
        }
        absent
    }

    /// What status shows: the targets still to visit, those failing, and the
    /// entries each is known to still owe.
    pub(crate) fn view(&self, draining: Vec<Target>) -> View {
        let mut failing = Vec::new();
        let mut seen = Vec::new();
        let mut stuck = Vec::new();
        for (target, state) in &self.targets {
            if !state.clean() {
                failing.push((*target, state.last_error.clone()));
            }
            if state.failures == 0 && !state.items.is_empty() {
                stuck.push((*target, state.items.keys().copied().collect()));
            }
            if !state.items.is_empty() {
                seen.push((*target, state.items.len() as u64));
            }
        }
        View {
            draining,
            failing,
            seen,
            stuck,
        }
    }
}
