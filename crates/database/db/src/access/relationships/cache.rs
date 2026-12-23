//! The judged states of each policy's log, kept between transactions so a
//! transaction grows one instead of judging the whole log again.
//!
//! A state is a memo of a pure function: the operations it holds and the
//! fingerprint of the revisions, versions and collections they are judged
//! under. It is named by its tips, and an operation is held only with its
//! whole causal past, so a state fits any view that holds each of its tips:
//! the view's own state is the state grown by what the view holds beyond it.
//! A state grown by a transaction that has not committed fits no other view
//! until it does, and one that aborted fits none and ages out.
//!
//! The list of kept states is swapped whole, and a list a reader still sees
//! keeps what it holds alive a while, so the states themselves are not in
//! it: each sits in a cell of its own entry, and taking it moves it out, so
//! a transaction that takes a state to grow it owns it without a copy.

use std::sync::Arc;

use cid::Cid;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, Atom, HopscotchMap, Lazy};
use relationship_log::LogState;

use crate::collection::identity::{AcpDomain, PolicyLookup};

/// How many states each policy keeps: enough for the transactions that
/// judge one policy at once to each find one to grow.
const KEPT: usize = 8;

/// A judged log and what it was judged from.
pub(crate) struct Cached {
    pub(crate) tips: Vec<Cid>,
    pub(crate) fingerprint: String,
    pub(crate) state: LogState<AcpDomain>,
}

/// One kept state: what names it, and the state, while nobody took it.
pub(crate) struct Kept {
    pub(crate) tips: Vec<Cid>,
    fingerprint: String,
    len: usize,
    cell: ArrayQueue<Arc<Cached>>,
}

/// Each policy's kept states, newest first.
type Slot = Arc<Atom<Vec<Arc<Kept>>>>;

static CACHE: Lazy<HopscotchMap<String, Slot, RandomState>> =
    Lazy::new(|| HopscotchMap::with_hasher(RandomState::default()));

fn slot(policy_id: &str) -> Slot {
    CACHE.get_or_insert(policy_id.to_owned(), Arc::new(Atom::new(Vec::new())))
}

/// What a judgement depends on besides the operations.
pub(crate) fn fingerprint(lookup: &PolicyLookup) -> String {
    format!(
        "{:?}|{:?}|{:?}",
        lookup.policy.chain.in_force(),
        lookup.versions,
        lookup.collections
    )
}

/// The states of `policy_id` judged under `fingerprint` none of whose tips
/// is in `unless`, the most grown first. A state that fits a view holding
/// `unless` and none of whose tips is among them holds none of them: an
/// operation of `unless` it held would be beneath a tip the view holds only
/// as one of `unless` too.
pub(crate) fn candidates(policy_id: &str, fingerprint: &str, unless: &[Cid]) -> Vec<Arc<Kept>> {
    let mut fitting: Vec<Arc<Kept>> = slot(policy_id).peek(|states| {
        states
            .iter()
            .filter(|kept| kept.fingerprint == fingerprint)
            .filter(|kept| !kept.tips.iter().any(|tip| unless.contains(tip)))
            .cloned()
            .collect()
    });
    fitting.sort_by_key(|kept| std::cmp::Reverse(kept.len));
    fitting
}

/// The state of `policy_id` named by exactly `tips` under `fingerprint`,
/// left in place.
pub(crate) fn exact(policy_id: &str, tips: &[Cid], fingerprint: &str) -> Option<Arc<Cached>> {
    let kept = slot(policy_id).peek(|states| {
        states
            .iter()
            .find(|kept| kept.tips == tips && kept.fingerprint == fingerprint)
            .cloned()
    })?;
    let cached = kept.cell.pop()?;
    let shared = cached.clone();
    // The cell was emptied by this caller alone, so it takes the state back.
    let _ = kept.cell.push(cached);
    Some(shared)
}

/// Take `kept`'s state out of `policy_id`'s states to grow it: the state
/// itself when nothing else holds it, else a copy; `None` when another
/// transaction took it first.
pub(crate) fn take(policy_id: &str, kept: &Arc<Kept>) -> Option<LogState<AcpDomain>> {
    let cached = kept.cell.pop()?;
    slot(policy_id).rcu(|states| {
        states
            .iter()
            .filter(|other| !Arc::ptr_eq(other, kept))
            .cloned()
            .collect()
    });
    Some(match Arc::try_unwrap(cached) {
        Ok(cached) => cached.state,
        Err(shared) => shared.state.clone(),
    })
}

/// Keep `cached` as one of `policy_id`'s states, in place of one named by
/// the same tips, the oldest beyond [`KEPT`] dropped.
pub(crate) fn keep(policy_id: &str, cached: Arc<Cached>) {
    let kept = Arc::new(Kept {
        tips: cached.tips.clone(),
        fingerprint: cached.fingerprint.clone(),
        len: cached.state.log().len(),
        cell: ArrayQueue::new(1),
    });
    let _ = kept.cell.push(cached);
    slot(policy_id).rcu(|states| {
        let mut list = Vec::with_capacity(KEPT);
        list.push(kept.clone());
        list.extend(
            states
                .iter()
                .filter(|other| !(other.tips == kept.tips && other.fingerprint == kept.fingerprint))
                .take(KEPT - 1)
                .cloned(),
        );
        list
    });
}
