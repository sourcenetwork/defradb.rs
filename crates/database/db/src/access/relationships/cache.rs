//! The last judged state of each policy's log, kept between transactions so
//! the next operation is judged against it instead of the whole log again.
//!
//! An entry is keyed by what fully determines it: the log's tips (every
//! operation held is in the causal past of one, so the tips name the set of
//! operations) and the fingerprint of the revisions, versions and collections
//! the log is judged under. It is a memo of a pure function, so an entry
//! made by a transaction that later aborted is still right for any
//! transaction that holds those same operations.

use std::sync::Arc;

use cid::Cid;
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, Lazy, SegQueue};
use relationship_log::LogState;

use crate::collection::identity::{AcpDomain, PolicyLookup};

/// A judged log and what it was judged from.
pub(crate) struct Cached {
    pub(crate) tips: Vec<Cid>,
    pub(crate) fingerprint: String,
    pub(crate) state: LogState<AcpDomain>,
}

/// Each policy's slot: a queue it is handed through, so a transaction that
/// takes the state owns it and grows it in place, and one that finds the
/// slot empty judges the log itself. It holds at most one state.
type Slot = Arc<SegQueue<Arc<Cached>>>;

static CACHE: Lazy<HopscotchMap<String, Slot, RandomState>> =
    Lazy::new(|| HopscotchMap::with_hasher(RandomState::default()));

fn slot(policy_id: &str) -> Slot {
    CACHE.get_or_insert(policy_id.to_owned(), Arc::new(SegQueue::new()))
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

/// The cached state of `policy_id`, when it was judged from exactly `tips`
/// under `fingerprint`. Taken out, so it can be grown without a copy.
pub(crate) fn take(
    policy_id: &str,
    tips: &[Cid],
    fingerprint: &str,
) -> Option<LogState<AcpDomain>> {
    let cached = slot(policy_id).pop()?;
    if cached.tips != tips || cached.fingerprint != fingerprint {
        return None;
    }
    Some(match Arc::try_unwrap(cached) {
        Ok(cached) => cached.state,
        Err(shared) => shared.state.clone(),
    })
}

/// The cached state of `policy_id` judged from exactly `tips` under
/// `fingerprint`, left in place.
pub(crate) fn peek(policy_id: &str, tips: &[Cid], fingerprint: &str) -> Option<Arc<Cached>> {
    let slot = slot(policy_id);
    let cached = slot.pop()?;
    if cached.tips != tips || cached.fingerprint != fingerprint {
        return None;
    }
    slot.push(cached.clone());
    Some(cached)
}

/// Keep `cached` as `policy_id`'s state.
pub(crate) fn keep(policy_id: &str, cached: Arc<Cached>) {
    let slot = slot(policy_id);
    while slot.pop().is_some() {}
    slot.push(cached);
}
