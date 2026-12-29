//! The read decision on a collection, asked of a batch of document IDs rather
//! than of the rows of a plan.
//!
//! A `BM25` path that crosses a relation is scored from the related
//! collection's own index, before the plan runs, so no permission filter sits
//! between the leaf's scores and the root they are lifted onto. This is the
//! same decision the filter makes, applied to the IDs those scores are keyed
//! by.

use futures::{stream, StreamExt};
use rapidhash::RapidHashMap;

use super::permission_filter::{AcpRead, AcpReadCheck, MAX_IN_FLIGHT_PERMISSION_CHECKS};
use crate::access_hooks::read::app_allows;
use crate::access_hooks::AppReadCheck;
use crate::error::Result;
use crate::prepared::PreparedInputMemo;
use crate::txn::AcpRegistrationProjection;
use std::sync::Arc;

/// What hides documents of one collection from the reader: its access policy
/// (with the reader's bypass) and an app read validator.
pub(crate) struct ReadGate {
    acp: Option<AcpReadCheck>,
    app: Option<AppReadCheck>,
}

impl ReadGate {
    /// The gate for a collection, or `None` when nothing hides any of its
    /// documents from this reader.
    pub(crate) fn new(
        acp: Option<AcpRead>,
        app: Option<AppReadCheck>,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<PreparedInputMemo>,
    ) -> Option<Self> {
        // A reader the node lets bypass document access is hidden nothing.
        let acp = acp.filter(|read| !(read.identity.is_authenticated() && read.dac_bypass));
        if acp.is_none() && app.is_none() {
            return None;
        }
        Some(Self {
            acp: acp.map(|read| AcpReadCheck::from_read(read, projection, retry_inputs)),
            app,
        })
    }

    /// Whether the reader may read `doc_id`.
    pub(crate) async fn allows(&self, doc_id: &str) -> Result<bool> {
        let allowed = match &self.acp {
            Some(acp) => acp.allows(doc_id).await?,
            None => true,
        };
        Ok(allowed && app_allows(self.app.as_ref(), doc_id).await?)
    }

    /// Drop the documents of `scores` the reader may not read. The checks run
    /// a bounded number at a time, as the permission filter's do.
    pub(crate) async fn retain_readable<V>(
        &self,
        scores: &mut RapidHashMap<String, V>,
    ) -> Result<()> {
        let ids: Vec<String> = scores.keys().cloned().collect();
        let mut checks = stream::iter(ids)
            .map(|id| async move { self.allows(&id).await.map(|allowed| (id, allowed)) })
            .buffer_unordered(MAX_IN_FLIGHT_PERMISSION_CHECKS);
        while let Some(check) = checks.next().await {
            let (id, allowed) = check?;
            if !allowed {
                scores.remove(&id);
            }
        }
        Ok(())
    }
}
