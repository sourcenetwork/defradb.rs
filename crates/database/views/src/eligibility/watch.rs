//! The cause from its definitions each view was last seen not to sync for,
//! so a change that makes a view ineligible is logged once
//! (`defra.view.sync.eligibility.becomes_ineligible`, `ViewEligibility`'s
//! `INV_LogOnce`).

use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::Atom;

use super::SyncRefusal;

/// Each active view's collection ID and the cause its definitions give now,
/// `None` when they let it sync.
pub type SyncCauses = Vec<(String, Option<SyncRefusal>)>;

/// Each view's last seen cause, by collection ID, an empty text for a view
/// seen eligible; `None` until the first look.
#[derive(Default)]
pub struct SyncWatch {
    seen: Atom<Option<RapidHashMap<String, String>>>,
}

impl SyncWatch {
    /// Records `causes`, every active view's cause now, as one snapshot, and
    /// logs at warn level each view whose cause is new since the snapshot it
    /// replaced: a view that was eligible, or ineligible for another cause.
    /// The first look, at open, and a view seen for the first time log
    /// nothing. Answers the refusals it logged.
    pub fn observe(&self, causes: SyncCauses) -> Vec<SyncRefusal> {
        let mut now = RapidHashMap::with_capacity(causes.len());
        for (id, refusal) in &causes {
            let text = refusal
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            now.insert(id.clone(), text);
        }
        let before = self.seen.swap(Some(now));
        let Some(before) = before.as_ref() else {
            return Vec::new();
        };
        let mut logged = Vec::new();
        for (id, refusal) in causes {
            let Some(refusal) = refusal else { continue };
            let text = refusal.to_string();
            if before.get(&id).is_some_and(|seen| *seen != text) {
                tracing::warn!(collection_id = %id, "{text}");
                logged.push(refusal);
            }
        }
        logged
    }
}
