//! Who a document under a policy may be sent to: the nodes that hold
//! `share` on it in the log this node holds. Every sending path asks here,
//! so being a registered replicator, or the document's create missing from
//! the log, grants nothing.

use relationship_log::SHARE;
use storage::corekv::Store;

use crate::access::relationships::{current, Stores};
use crate::database::DB;

/// The actor that stands for an identity no peer proved: it holds what a
/// grant to everyone gives.
pub(super) const EVERYONE: &str = "*";

impl<S> DB<S>
where
    S: Store,
{
    /// Whether the node whose identity is `peer` (`None` for a peer that
    /// proved none) holds `share` on `doc_id` under `policy_id` in the log
    /// this node holds now, read in one snapshot: whether this node may send
    /// it the document's blocks. A document whose create does not count here
    /// is shared with nobody.
    pub async fn may_share(
        &self,
        policy_id: &str,
        doc_id: &str,
        peer: Option<&str>,
    ) -> crate::Result<bool> {
        let txn = self.new_txn(true).await?;
        let held = async {
            let systemstore = txn.systemstore()?;
            let cached = current(&Stores::of(&systemstore), policy_id)
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?;
            cached
                .state
                .holds_permission(
                    &doc_id.to_owned(),
                    &peer.unwrap_or(EVERYONE).to_owned(),
                    SHARE,
                )
                .map_err(|e| crate::Error::Other(e.to_string()))
        }
        .await;
        let _ = txn.discard();
        held
    }
}
