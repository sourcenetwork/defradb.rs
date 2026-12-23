//! Registrations that wait for what their create was admitted on.
//!
//! The provider refuses a gated create for good when it does not hold the
//! object the create names, or the grant its creator was admitted on, and the
//! refused document is deleted. Owed records are read in key order, not in
//! the order they were made, so a gated registration is sent only once the
//! registrations of the objects it names, and those grants, are settled
//! (`proofs/tla/OwedParent.tla`). One the provider refused for good, or a
//! grant it refused, holds nothing back: the provider then answers for the
//! child as well.

use defra_core::thread_bounds::MaybeBoxFuture;

use super::registration::SettleError;
use super::ExternalDocumentAcp;
use crate::error::{Error, Result};
use crate::outbox::{OwedChange, OwedState, StagedCount};
use crate::pending::PendingRegistration;

/// The most registrations one pass keeps to try again after its changes.
pub(super) const MAX_RETRIED_HELD: usize = 256;

/// Whether settling one of `page` may settle another record first.
pub(super) fn settles_others(page: &[PendingRegistration]) -> bool {
    page.iter()
        .any(|owed| owed.gated && !owed.relationships.is_empty())
}

/// What a registration waits for.
enum Wait {
    Registration(Box<PendingRegistration>),
    Change(u64),
}

impl Wait {
    fn error(&self, owed: &PendingRegistration) -> Error {
        let what = match self {
            Self::Registration(parent) => {
                format!(
                    "the registration of {}/{}",
                    parent.resource_name, parent.doc_id
                )
            }
            Self::Change(seq) => format!("owed change {seq}"),
        };
        Error::ProviderUnavailable(format!(
            "the registration of {}/{} waits for {what}",
            owed.resource_name, owed.doc_id
        ))
    }
}

impl ExternalDocumentAcp {
    async fn waits_for(&self, owed: &PendingRegistration) -> Result<Option<Wait>> {
        if !owed.gated || owed.replica_of.is_some() {
            return Ok(None);
        }
        for link in &owed.relationships {
            let parent = self
                .owed(&owed.policy_id, &link.target_resource, &link.target_doc_id)
                .await?
                .filter(|parent| !parent.create_refused() && parent.key() != owed.key());
            if let Some(parent) = parent {
                return Ok(Some(Wait::Registration(Box::new(parent))));
            }
        }
        for &seq in &owed.after_changes {
            let waiting = self
                .owed_change(seq)
                .await?
                .is_some_and(|change| !matches!(change.state, OwedState::Refused { .. }));
            if waiting {
                return Ok(Some(Wait::Change(seq)));
            }
        }
        Ok(None)
    }

    async fn owed_change(&self, seq: u64) -> Result<Option<OwedChange>> {
        let txn = self.begin(true).await?;
        let changes = self.owed_changes(&txn.acpstore(), StagedCount::new());
        let change = changes.get(seq).await;
        drop(changes);
        txn.discard()
            .map_err(|error| Error::Storage(error.to_string()))?;
        change
    }

    /// The error of a registration that cannot be sent yet, if it cannot.
    pub(super) async fn held_back(&self, owed: &PendingRegistration) -> Result<Option<Error>> {
        Ok(self.waits_for(owed).await?.map(|wait| wait.error(owed)))
    }

    /// Settle the registrations `owed` waits for that were not tried yet,
    /// then refuse while it still waits.
    pub(super) fn settle_awaited<'a>(
        &'a self,
        owed: &'a PendingRegistration,
    ) -> MaybeBoxFuture<'a, std::result::Result<(), SettleError>> {
        Box::pin(async move {
            for _ in 0..=owed.relationships.len() {
                let Some(wait) = self.waits_for(owed).await.map_err(SettleError::Lookup)? else {
                    return Ok(());
                };
                let error = wait.error(owed);
                match wait {
                    Wait::Registration(parent)
                        if parent.state == OwedState::Staged && parent.attempts == 0 =>
                    {
                        match self.settle_outcome(&parent, None).await {
                            Ok(()) => {}
                            // The provider is away for the child as well.
                            Err(SettleError::Provider(error @ Error::ProviderUnavailable(_))) => {
                                return Err(SettleError::Provider(error));
                            }
                            // Refused for good, it holds nothing back.
                            Err(SettleError::Provider(Error::CreateNotAuthorized { .. })) => {}
                            Err(_) => return Err(SettleError::Held(error)),
                        }
                    }
                    _ => return Err(SettleError::Held(error)),
                }
            }
            match self.held_back(owed).await.map_err(SettleError::Lookup)? {
                Some(error) => Err(SettleError::Held(error)),
                None => Ok(()),
            }
        })
    }

    /// Try again the registrations a pass found waiting, now that its changes
    /// are settled: how many settled.
    pub(super) async fn settle_held(&self, held: &[PendingRegistration]) -> u64 {
        let mut settled = 0;
        for owed in held {
            match self.settle_outcome(owed, None).await {
                Ok(()) => settled += 1,
                Err(SettleError::Provider(Error::ProviderUnavailable(_))) => break,
                Err(_) => {}
            }
        }
        settled
    }
}
