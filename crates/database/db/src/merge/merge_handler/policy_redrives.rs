//! At most one re-drive per policy at a time (`proofs/tla/ForeignPolicy.tla`,
//! `moved`).
//!
//! A busy home reaches a new state with every block it finalizes, and each
//! one asks again about everything parked under its policies. While a
//! re-drive of a policy runs, the notices that arrive for it fold into one
//! more run after it, which reads the newest state; they never start a
//! second re-drive beside it, and none is lost.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;

use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use regolith::sync::Atom;

/// No re-drive of the policy runs.
const IDLE: u8 = 0;
/// A re-drive runs, and nothing arrived since it began.
const RUNNING: u8 = 1;
/// A re-drive runs, and a notice arrived since it began: it runs once more.
const AGAIN: u8 = 2;
/// The policy's entry is being removed: a notice waits for a new one.
const GONE: u8 = 3;

/// The state of each policy's re-drive: one entry per policy re-driven while
/// it is routed elsewhere. [`PolicyRedrives::forget`] removes it when its
/// route goes: at once when idle, or when the running re-drive ends.
type States = HopscotchMap<String, Arc<PolicyState>, RandomState>;

#[derive(Default)]
pub(crate) struct PolicyRedrives {
    states: Arc<States>,
}

/// One route generation's cancellation flag.
#[derive(Clone, Default)]
struct Route {
    generation: u64,
    removed: Arc<AtomicBool>,
}

/// One policy's re-drive: whether one runs, how many parked objects its runs
/// have released so far, and the current route generation.
struct PolicyState {
    run: AtomicU8,
    released: AtomicUsize,
    route: Atom<Route>,
}

impl Default for PolicyState {
    fn default() -> Self {
        Self {
            run: AtomicU8::default(),
            released: AtomicUsize::default(),
            route: Atom::new(Route::default()),
        }
    }
}

impl PolicyState {
    /// Use a fresh cancellation flag after a route was removed and added
    /// while its previous re-drive still runs.
    fn renew_route(&self) {
        self.route.rcu(|route| {
            if route.removed.load(Ordering::Acquire) {
                Route {
                    generation: route.generation.saturating_add(1),
                    removed: Arc::new(AtomicBool::new(false)),
                }
            } else {
                route.clone()
            }
        });
    }

    fn route(&self) -> Route {
        self.route.load_clone()
    }

    fn forgotten(&self) -> bool {
        self.route().removed.load(Ordering::SeqCst)
    }
}

/// The right to run a policy's re-drive, held by the one task running it.
/// A turn dropped before [`Turn::again`] ended it, by a task that stopped
/// early or panicked, ends there, so the policy's next notice starts a
/// re-drive again; a notice folded into it is left to the sweep.
pub(crate) struct Turn {
    states: Arc<States>,
    key: String,
    state: Arc<PolicyState>,
    ended: bool,
}

impl PolicyRedrives {
    /// The turn to re-drive `policy`, or `None` when one is running: that
    /// one then runs once more.
    pub(crate) fn begin(&self, policy: &str) -> Option<Turn> {
        let key = policy_key(policy);
        let mut state = self.states.get_or_insert(key.clone(), Arc::default());
        let mut current = state.run.load(Ordering::Acquire);
        loop {
            if current == GONE {
                std::hint::spin_loop();
                state = self.states.get_or_insert(key.clone(), Arc::default());
                current = state.run.load(Ordering::Acquire);
                continue;
            }
            state.renew_route();
            let next = if current == IDLE { RUNNING } else { AGAIN };
            match state
                .run
                .compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(IDLE) => {
                    return Some(Turn {
                        states: Arc::clone(&self.states),
                        key,
                        state,
                        ended: false,
                    })
                }
                Ok(_) => return None,
                Err(seen) => current = seen,
            }
        }
    }

    /// Removes `policy`'s entry, and whether it did now. A notice racing the
    /// removal waits for it and starts on a new entry, so no two re-drives
    /// of the policy run side by side. An entry whose re-drive runs is
    /// marked instead, and its turn removes it when it ends.
    pub(crate) fn forget(&self, policy: &str) -> bool {
        let key = policy_key(policy);
        let Some(state) = self.states.get(&key) else {
            return false;
        };
        state.route().removed.store(true, Ordering::SeqCst);
        reclaim(&self.states, key, &state)
    }

    /// How many parked objects of `policy` its re-drives have released.
    pub(crate) fn released(&self, policy: &str) -> usize {
        self.states
            .get(&policy_key(policy))
            .map_or(0, |state| state.released.load(Ordering::Acquire))
    }
}

impl Turn {
    /// Shared with the changes this turn releases until they are drained.
    pub(crate) fn route_removed(&self) -> Arc<AtomicBool> {
        self.state.route().removed
    }

    /// Count `objects` this run released.
    pub(crate) fn released(&self, objects: usize) {
        self.state.released.fetch_add(objects, Ordering::AcqRel);
    }

    /// Whether the re-drive just run must run again because a notice arrived
    /// while it ran. `false` ends the turn.
    pub(crate) fn again(&mut self) -> bool {
        if self
            .state
            .run
            .compare_exchange(AGAIN, RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
        let again = self
            .state
            .run
            .compare_exchange(RUNNING, IDLE, Ordering::SeqCst, Ordering::Acquire)
            .is_err();
        self.ended = !again;
        if self.ended {
            self.reclaim_if_forgotten();
        }
        again
    }

    fn reclaim_if_forgotten(&self) {
        if self.state.forgotten() {
            reclaim(&self.states, self.key.clone(), &self.state);
        }
    }
}

/// Removes `state`, `key`'s entry, if no re-drive of it runs.
fn reclaim(states: &States, key: String, state: &Arc<PolicyState>) -> bool {
    if state
        .run
        .compare_exchange(IDLE, GONE, Ordering::SeqCst, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    states.compute(key, |held| match held {
        Some(held) if Arc::ptr_eq(held, state) => None,
        held => held.cloned(),
    });
    true
}

impl Drop for Turn {
    /// A turn ended by [`Turn::again`] is not touched again: the policy's
    /// state may already belong to the next turn.
    fn drop(&mut self) {
        if !self.ended {
            self.state.run.store(IDLE, Ordering::SeqCst);
            self.reclaim_if_forgotten();
        }
    }
}

/// A policy identifier as one key, however its hex is spelled.
fn policy_key(policy: &str) -> String {
    policy
        .strip_prefix("0x")
        .or_else(|| policy.strip_prefix("0X"))
        .unwrap_or(policy)
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A removed route's idle entry goes at once, and the next notice starts
    /// on a new entry.
    #[test]
    fn a_removed_policys_idle_entry_is_reclaimed() {
        let redrives = PolicyRedrives::default();
        let mut turn = redrives.begin("0xAB").expect("the first notice runs");
        let removed = turn.route_removed();
        assert!(!turn.again());
        drop(turn);
        assert!(redrives.forget("AB"));
        assert!(removed.load(Ordering::Acquire));
        assert!(redrives.states.is_empty());
        assert!(!redrives.forget("ab"));
        let turn = redrives
            .begin("ab")
            .expect("a notice after the removal runs");
        assert!(!turn.route_removed().load(Ordering::Acquire));
        assert!(redrives.begin("ab").is_none());
        drop(turn);
    }

    /// A route removed and added again while its old re-drive still runs
    /// gets a fresh cancellation flag for the folded notice.
    #[test]
    fn a_readded_route_is_not_cancelled_by_the_old_ones_flag() {
        let redrives = PolicyRedrives::default();
        let mut turn = redrives.begin("0xAB").expect("the first notice runs");
        let removed = turn.route_removed();
        assert!(!redrives.forget("ab"), "a running re-drive keeps its entry");
        assert!(
            redrives.begin("ab").is_none(),
            "the re-added notice folds in"
        );
        assert!(turn.again(), "the folded notice runs");
        let readded = turn.route_removed();
        assert!(!Arc::ptr_eq(&removed, &readded));
        assert!(removed.load(Ordering::Acquire));
        assert!(!readded.load(Ordering::Acquire));
        assert!(!turn.again());
        assert!(
            !redrives.states.is_empty(),
            "the live route keeps its entry"
        );
    }

    /// A route that goes while its re-drive runs leaves no entry behind: the
    /// turn removes it when it ends, however it ends.
    #[test]
    fn a_route_removed_during_its_redrive_is_reclaimed_when_the_turn_ends() {
        let redrives = PolicyRedrives::default();
        let mut turn = redrives.begin("0xAB").expect("the first notice runs");
        assert!(!redrives.forget("ab"), "a running re-drive keeps its entry");
        assert!(!turn.again());
        assert!(redrives.states.is_empty(), "the ended turn removed it");
        drop(turn);

        let turn = redrives.begin("ab").expect("a new entry");
        assert!(!redrives.forget("ab"));
        drop(turn);
        assert!(redrives.states.is_empty(), "a dropped turn removes it too");
        assert!(redrives.begin("ab").is_some(), "the next notice runs");
    }

    /// Notices that arrive while a policy's re-drive runs start no second
    /// one: they fold into one more run, after which the turn ends and the
    /// next notice starts a new one.
    #[test]
    fn notices_during_a_redrive_fold_into_one_more_run() {
        let redrives = PolicyRedrives::default();
        let mut turn = redrives.begin("0xAB").expect("the first notice runs");
        assert!(redrives.begin("ab").is_none());
        assert!(redrives.begin("AB").is_none());
        assert!(
            redrives.begin("other").is_some(),
            "another policy runs apart"
        );
        turn.released(2);
        assert_eq!(redrives.released("0XAB"), 2);
        assert!(turn.again(), "the folded notices run once more");
        assert!(!turn.again(), "nothing arrived during that run");
        let next = redrives.begin("ab").expect("the next notice starts a turn");
        drop(turn);
        assert!(
            redrives.begin("ab").is_none(),
            "an ended turn dropped leaves the next one running"
        );
        drop(next);
    }

    /// A turn dropped before it ended, by a task that stopped early or
    /// panicked, ends: the policy's next notice starts a re-drive.
    #[test]
    fn a_turn_dropped_before_it_ended_lets_the_next_notice_run() {
        let redrives = PolicyRedrives::default();
        let turn = redrives.begin("ab").expect("the first notice runs");
        assert!(redrives.begin("ab").is_none(), "a notice folds in");
        drop(turn);
        let mut next = redrives.begin("ab").expect("the next notice starts a turn");
        assert!(redrives.begin("ab").is_none());
        assert!(next.again(), "the folded notice runs once more");
        assert!(!next.again());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _turn = redrives.begin("ab").expect("a turn");
            panic!("the re-drive panicked");
        }))
        .is_err());
        assert!(
            redrives.begin("ab").is_some(),
            "a turn its task panicked in ends too"
        );
    }
}
