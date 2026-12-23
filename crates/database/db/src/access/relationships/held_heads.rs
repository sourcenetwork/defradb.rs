//! The heads of a policy's log as each open transaction holds them, read
//! once per transaction and kept by its own writes.
//!
//! The heads are one head set, and every read of it folds the merges
//! written since it was last written whole: a cost that grows with the
//! log's writes. A transaction reads the heads several times (the parents
//! of what it writes, the tips it judges from, the state its documents are
//! judged against), so the first read is kept for it and each of its own
//! writes to the set is applied to what is kept. Nothing another
//! transaction does is ever seen through it: an entry is the transaction's
//! own read and writes, and it is found only through that transaction.

use std::sync::Arc;

use cid::Cid;
use datastore::NamespaceView;
use rapidhash::fast::RandomState;
use regolith::sync::{Atom, HopscotchMap, Lazy};

/// How many transactions per policy keep their heads: past that, the
/// oldest read again. An entry names its transaction by ID, never holding
/// it, so one whose transaction ended stays until it is the oldest.
const KEPT: usize = 32;

#[derive(Clone)]
struct Entry {
    txn: u64,
    heads: Arc<Vec<Cid>>,
}

type Slot = Arc<Atom<Vec<Entry>>>;

static HELD: Lazy<HopscotchMap<String, Slot, RandomState>> =
    Lazy::new(|| HopscotchMap::with_hasher(RandomState::default()));

fn slot(policy_id: &str) -> Slot {
    HELD.get_or_insert(policy_id.to_owned(), Arc::new(Atom::new(Vec::new())))
}

/// The heads of `policy_id` the transaction of `view` read, with its own
/// writes since.
pub(super) fn read(view: &NamespaceView, policy_id: &str) -> Option<Vec<Cid>> {
    let txn = view.transaction_id();
    slot(policy_id).peek(|entries| {
        entries
            .iter()
            .find(|entry| entry.txn == txn)
            .map(|entry| entry.heads.as_ref().clone())
    })
}

/// Keep `heads` as what the transaction of `view` holds of `policy_id`.
pub(super) fn keep(view: &NamespaceView, policy_id: &str, heads: Vec<Cid>) {
    let txn = view.transaction_id();
    let heads = Arc::new(heads);
    slot(policy_id).rcu(|entries| {
        let mut kept = Vec::with_capacity(KEPT);
        kept.push(Entry {
            txn,
            heads: heads.clone(),
        });
        kept.extend(
            entries
                .iter()
                .filter(|entry| entry.txn != txn)
                .take(KEPT - 1)
                .cloned(),
        );
        kept
    });
}

/// The transaction of `view` wrote `cid`, as a head when `head`, on top of
/// `parents`: what it keeps follows, as the head set does.
pub(super) fn wrote(view: &NamespaceView, policy_id: &str, cid: &Cid, parents: &[Cid], head: bool) {
    let Some(mut heads) = read(view, policy_id) else {
        return;
    };
    heads.retain(|one| !parents.contains(one));
    if head && !heads.contains(cid) {
        heads.push(*cid);
        heads.sort();
    }
    keep(view, policy_id, heads);
}
