//! Taking a peer's bundle in on the node that merges its blocks: what it
//! stores releases the received blocks held back for it.

use storage::corekv::Store;

use super::{PolicyBundle, ReceivedBundle};
use crate::merge::merge_handler::DbMergeHandler;
use crate::Result;

impl<S, B> DbMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + 'static,
{
    /// Take `bundle` in, as from a peer, and re-drive the blocks held back
    /// for the operations, creates and policy it stored.
    pub async fn take_in_policy_bundle(&self, bundle: PolicyBundle) -> Result<ReceivedBundle> {
        let policy = bundle.policy_id.clone();
        let received = self.db.receive_policy_bundle(bundle).await?;
        if received.stored_anything() {
            let policies = if received.policy_arrived {
                vec![policy]
            } else {
                Vec::new()
            };
            self.release_access(&received.operations_stored, &received.created, &policies)
                .await;
        }
        Ok(received)
    }
}
