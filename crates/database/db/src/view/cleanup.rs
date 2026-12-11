//! Durable cleanup for an AddView that registered ACP objects and did not commit.

use std::sync::Arc;

use defra_core::RequestContext;
use identity::Did;
use serde::{Deserialize, Serialize};
use storage::corekv::{IterOptions, Key, Store};
use storage::keys::systemstore::ViewAcpCleanupKey;

use crate::database::DB;
use crate::error::{Error, Result};
use crate::txn::{OwedAcpRegistration, RegisteredAcpObject};

/// The most bytes of the provider's last refusal a record keeps, as an owed
/// registration keeps it ([`acp::PendingRegistration`]): the record is read
/// on every sweep, and a provider repeating itself must not grow it.
const MAX_REASON_BYTES: usize = 512;

/// The most submissions a record is given before it is left for the node's
/// report alone, as an owed registration is
/// ([`acp::MAX_FAILED_SUBMISSIONS`]): a provider that keeps refusing would
/// otherwise be asked for ever, on every sweep.
const MAX_FAILED_CLEANUPS: u32 = acp::MAX_FAILED_SUBMISSIONS;

#[derive(Clone, Serialize, Deserialize)]
struct PendingViewAcpCleanup {
    creator: String,
    policy_id: String,
    resource: String,
    object_id: String,
    /// What lets the node unregister the object as `creator`, in the outbox's
    /// own shape and under its own bounds
    /// ([`acp::OwedAuthority`]): its key for that DID, or the delegation the
    /// AddView carried, as it presented it. `None` when the request carried
    /// nothing the provider takes, which is what a record written before this
    /// field existed reads as: the cleanup then asks the request, and a later
    /// sweep asks for a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authority: Option<acp::OwedAuthority>,
    /// Whether the recorded delegation was presented as bound to the one
    /// command the AddView sent. A provider takes neither kind in the other's
    /// place, so the cleanup presents it the same way
    /// ([`acp::PendingRegistration::request_bound`]).
    #[serde(default, skip_serializing_if = "is_plain")]
    request_bound: bool,
    /// Submissions the provider answered with an error, one after the other
    /// ([`acp::PendingRegistration::attempts`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    attempts: u32,
    /// Why the last submission failed, cut to [`MAX_REASON_BYTES`]
    /// ([`acp::PendingRegistration::last_error`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
}

fn is_plain(request_bound: &bool) -> bool {
    !*request_bound
}

fn is_zero(attempts: &u32) -> bool {
    *attempts == 0
}

impl PendingViewAcpCleanup {
    fn new(
        creator: &Did,
        object: &RegisteredAcpObject,
        authority: Option<acp::OwedAuthority>,
        request_bound: bool,
    ) -> Self {
        Self {
            creator: creator.to_string(),
            policy_id: object.policy_id().to_owned(),
            resource: object.resource().to_owned(),
            object_id: object.object_id().to_owned(),
            authority,
            request_bound,
            attempts: 0,
            last_error: None,
        }
    }

    /// This record with `error` as why its last submission failed, kept to
    /// [`MAX_REASON_BYTES`] on a character boundary.
    fn failed(&self, error: &str) -> Self {
        let mut keep = error.len().min(MAX_REASON_BYTES);
        while keep > 0 && !error.is_char_boundary(keep) {
            keep -= 1;
        }
        Self {
            creator: self.creator.clone(),
            policy_id: self.policy_id.clone(),
            resource: self.resource.clone(),
            object_id: self.object_id.clone(),
            authority: self.authority.clone(),
            request_bound: self.request_bound,
            attempts: self.attempts.saturating_add(1),
            last_error: Some(error[..keep].to_owned()),
        }
    }

    fn object(&self) -> RegisteredAcpObject {
        RegisteredAcpObject::new(
            self.policy_id.clone(),
            self.resource.clone(),
            self.object_id.clone(),
        )
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    pub(crate) async fn stage_view_acp_cleanup(
        self: &Arc<Self>,
        request: &RequestContext,
        creator: &Did,
        objects: &[RegisteredAcpObject],
    ) -> Result<()> {
        if objects.is_empty() {
            return Ok(());
        }
        // What the request lets the node act as `creator` with, recorded so
        // a sweep after the request is gone can still unregister the object:
        // the provider's own answer for the DID, else the delegation the
        // request carried. A request that carried nothing the provider takes
        // records none, and the cleanup then waits for a credential.
        let authority = match self.document_acp() {
            Some(provider) => match provider.owed_authority(creator) {
                Ok(authority) => Some(authority),
                Err(error) => {
                    let recorded = request
                        .bearer_token_for(creator.as_str())
                        .map(|token| acp::OwedAuthority::Delegation { token });
                    if recorded.is_none() {
                        tracing::warn!(%error, creator = %creator, "an incomplete AddView's ACP cleanup records no authority");
                    }
                    recorded
                }
            },
            None => None,
        };
        let request_bound = request.bearer_names_request();
        let creator = creator.clone();
        let objects = objects.to_vec();
        // The record is the only thing the owed-work sweep can find, and
        // nothing re-drives this write once the request is gone: a conflict
        // here would drop the cleanup for good, so it runs under the node's
        // retry policy as a failure record does.
        self.transact_db(move |txn| {
            let creator = creator.clone();
            let objects = objects.clone();
            let authority = authority.clone();
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                for object in &objects {
                    let pending = PendingViewAcpCleanup::new(
                        &creator,
                        object,
                        authority.clone(),
                        request_bound,
                    );
                    let value = serde_json::to_vec(&pending).map_err(|error| {
                        Error::Other(format!("could not encode view ACP cleanup: {error}"))
                    })?;
                    systemstore
                        .set(&ViewAcpCleanupKey::new(object.object_id()).bytes(), &value)
                        .await?;
                }
                Ok(())
            })
        })
        .await
    }

    async fn pending_view_acp_cleanups(&self) -> Result<Vec<PendingViewAcpCleanup>> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let mut iter = systemstore
            .iterator(IterOptions::default().with_prefix(ViewAcpCleanupKey::prefix()))
            .await?;
        let mut pending = Vec::new();
        // One record this build cannot read must not starve the rest: it is
        // reported and left in place, and the others are settled.
        while let Some(pair) = iter.next().await? {
            match serde_json::from_slice(&pair.value) {
                Ok(cleanup) => pending.push(cleanup),
                Err(error) => tracing::warn!(
                    %error,
                    object_id = %String::from_utf8_lossy(&pair.key),
                    "could not decode an AddView ACP cleanup record; leaving it owed"
                ),
            }
        }
        iter.close().await?;
        drop(systemstore);
        txn.discard()?;
        Ok(pending)
    }

    async fn clear_view_acp_cleanup(&self, object_id: &str) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        systemstore
            .delete(&ViewAcpCleanupKey::new(object_id).bytes())
            .await?;
        drop(systemstore);
        txn.commit().await
    }

    /// Replace the record for `cleanup` with `next`, under the node's retry
    /// policy: the sweep's only other writer is this one, and a conflict that
    /// dropped the new attempt count would ask the provider again for ever.
    async fn restage_view_acp_cleanup(
        self: &Arc<Self>,
        cleanup: &PendingViewAcpCleanup,
        next: PendingViewAcpCleanup,
    ) -> Result<()> {
        let object_id = cleanup.object_id.clone();
        self.transact_db(move |txn| {
            let next = next.clone();
            let object_id = object_id.clone();
            Box::pin(async move {
                let value = serde_json::to_vec(&next).map_err(|error| {
                    Error::Other(format!("could not encode view ACP cleanup: {error}"))
                })?;
                txn.systemstore()?
                    .set(&ViewAcpCleanupKey::new(&object_id).bytes(), &value)
                    .await?;
                Ok(())
            })
        })
        .await
    }

    pub(crate) async fn settle_view_acp_cleanup(self: &Arc<Self>) {
        let Some(provider) = self.document_acp().cloned() else {
            return;
        };
        let defined = match self.get_all_active_collections_internal() {
            Ok(collections) => collections
                .into_iter()
                .map(|collection| collection.collection_id)
                .collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(%error, "kept pending AddView ACP cleanup: the catalog could not be read");
                return;
            }
        };
        let pending = match self.pending_view_acp_cleanups().await {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, "kept pending AddView ACP cleanup: the records could not be read");
                return;
            }
        };
        for cleanup in pending {
            if defined.iter().any(|id| id == &cleanup.object_id) {
                if let Err(error) = self.clear_view_acp_cleanup(&cleanup.object_id).await {
                    tracing::warn!(%error, object_id = %cleanup.object_id, "could not clear adopted AddView ACP cleanup");
                }
                continue;
            }
            if cleanup.attempts >= MAX_FAILED_CLEANUPS {
                tracing::warn!(
                    object_id = %cleanup.object_id,
                    attempts = cleanup.attempts,
                    last_error = %cleanup.last_error.as_deref().unwrap_or(""),
                    "AddView ACP cleanup was refused as often as it is tried; it stays owed and is reported"
                );
                continue;
            }
            let creator = match Did::new(&cleanup.creator) {
                Ok(creator) => creator,
                Err(error) => {
                    tracing::warn!(%error, creator = %cleanup.creator, "could not decode AddView ACP cleanup creator");
                    continue;
                }
            };
            let object = cleanup.object();
            match self
                .unregister_object(&cleanup, &provider, &creator, object)
                .await
            {
                Ok(()) => {
                    if let Err(error) = self.clear_view_acp_cleanup(&cleanup.object_id).await {
                        tracing::warn!(%error, object_id = %cleanup.object_id, "could not clear settled AddView ACP cleanup");
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, object_id = %cleanup.object_id, "could not settle AddView ACP cleanup; it stays owed");
                    let next = cleanup.failed(&error.to_string());
                    if let Err(error) = self.restage_view_acp_cleanup(&cleanup, next).await {
                        tracing::warn!(%error, object_id = %cleanup.object_id, "could not record an AddView ACP cleanup attempt");
                    }
                }
            }
        }
    }

    /// Unregister `object` for `creator` with the authority the record holds.
    /// A record written before authority was recorded holds none, and the
    /// node presents nothing: it then waits for a credential.
    async fn unregister_object(
        &self,
        cleanup: &PendingViewAcpCleanup,
        provider: &Arc<dyn acp::DocumentACP>,
        creator: &Did,
        object: RegisteredAcpObject,
    ) -> Result<()> {
        OwedAcpRegistration::unregister_with_authority(
            Arc::clone(provider),
            creator.clone(),
            vec![object],
            cleanup.authority.clone(),
            cleanup.request_bound,
        )
        .await
    }

    pub(crate) async fn resume_view_acp_cleanup(self: &Arc<Self>) {
        self.settle_view_acp_cleanup().await;
    }
}
