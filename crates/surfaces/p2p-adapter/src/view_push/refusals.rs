//! The direct view pushes this node's receivers refused
//! (`defra.view.sync.push.refusal`): counted per view, receiver and reason
//! for the node's sync status, and under `defradb.view.push.refused` by view
//! and reason.

use regolith::sync::Atom;
use serde::Serialize;

/// One view, receiver and reason, with how many pushes it refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RefusedPush {
    /// The view's name.
    pub view: String,
    /// The view's collection ID.
    pub collection_id: String,
    /// The receiver's peer ID.
    pub peer: String,
    /// The reason the receiver gave.
    pub reason: String,
    /// How many pushes it refused with that reason.
    pub count: u64,
}

/// The refusals one node's pushes got, swapped whole on each change.
#[derive(Default)]
pub struct ViewPushRefusals {
    refused: Atom<Vec<RefusedPush>>,
}

impl ViewPushRefusals {
    /// Counts one push of `view` (`collection_id`) that `peer` refused with
    /// `reason`.
    pub fn record(&self, view: &str, collection_id: &str, peer: &str, reason: &str) {
        telemetry::record_view_push_refused(collection_id, reason);
        self.refused.rcu(|current| {
            let mut next = current.clone();
            match next.iter_mut().find(|refused| {
                refused.collection_id == collection_id
                    && refused.peer == peer
                    && refused.reason == reason
            }) {
                Some(refused) => refused.count = refused.count.saturating_add(1),
                None => next.push(RefusedPush {
                    view: view.to_owned(),
                    collection_id: collection_id.to_owned(),
                    peer: peer.to_owned(),
                    reason: reason.to_owned(),
                    count: 1,
                }),
            }
            next
        });
    }

    /// Every refusal counted so far.
    pub fn snapshot(&self) -> Vec<RefusedPush> {
        self.refused.load_clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.view.sync.push.refusal")]
    fn each_refusal_counts_once_per_view_receiver_and_reason() {
        let refusals = ViewPushRefusals::default();
        refusals.record("UserView", "bafy-view", "peer-b", "ViewMaintainedHere");
        refusals.record("UserView", "bafy-view", "peer-b", "ViewMaintainedHere");
        refusals.record("UserView", "bafy-view", "peer-c", "ViewNotSyncable");
        let snapshot = refusals.snapshot();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].count, 2);
        assert_eq!(snapshot[1].reason, "ViewNotSyncable");
        assert_eq!(snapshot[1].count, 1);
    }
}
