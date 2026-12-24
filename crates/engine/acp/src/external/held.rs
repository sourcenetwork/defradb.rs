//! Registrations that wait for what their create was admitted on.
//!
//! The provider refuses a gated create for good when it does not hold the
//! object the create names, or the grant its creator was admitted on, and the
//! refused document is deleted. Owed records are read in key order, not in
//! the order they were made, so a gated registration is sent only once the
//! registrations of the objects it names or was admitted through, and those
//! grants, are settled. The objects it was admitted through are recorded with
//! it: a record between them may be gone first
//! (`proofs/tla/OwedParent.tla`). One the provider refused for good, or a
//! grant it refused, holds nothing back: the provider then answers for the
//! child as well.

use rapidhash::{HashSetExt, RapidHashSet};

use super::registration::{is_registration_retryable, SettleError};
use super::{ExternalDocumentAcp, RedriveReport};
use crate::error::{Error, Result};
use crate::outbox::{OwedChange, OwedState, StagedCount};
use crate::pending::PendingRegistration;

/// The most registrations one pass keeps to try again after its changes.
pub(super) const MAX_RETRIED_HELD: usize = 256;

/// A registration a pass counted as failed because it waits.
pub(super) struct Held {
    pub(super) owed: PendingRegistration,
    /// Whether it was counted as one another pass may settle.
    pub(super) sendable: bool,
}

/// Whether settling one of `page` may settle another record first.
pub(super) fn settles_others(page: &[PendingRegistration]) -> bool {
    page.iter().any(|owed| owed.follows().next().is_some())
}

/// What a registration waits for.
enum Wait {
    Registration(Box<PendingRegistration>),
    Change(Box<OwedChange>),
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
            Self::Change(change) => format!("owed change {}", change.seq),
        };
        Error::ProviderUnavailable(format!(
            "the registration of {}/{} waits for {what}",
            owed.resource_name, owed.doc_id
        ))
    }
}

/// Whether nobody was sent `owed` yet.
fn untried(owed: &PendingRegistration) -> bool {
    owed.state == OwedState::Staged && owed.attempts == 0
}

impl ExternalDocumentAcp {
    async fn waits_for(&self, owed: &PendingRegistration) -> Result<Option<Wait>> {
        for (resource, object) in owed.follows() {
            let parent = self
                .owed(&owed.policy_id, resource, object)
                .await?
                .filter(|parent| !parent.create_refused());
            if let Some(parent) = parent {
                return Ok(Some(Wait::Registration(Box::new(parent))));
            }
        }
        for &seq in &owed.after.changes {
            let change = self
                .owed_change(seq)
                .await?
                .filter(|change| !matches!(change.state, OwedState::Refused { .. }));
            if let Some(change) = change {
                return Ok(Some(Wait::Change(Box::new(change))));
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

    /// Settle the registrations `owed` follows that were not tried yet, and
    /// those they follow, the first of them first; then refuse while `owed`
    /// still waits. `settled` counts them. The records may name each other as deep as documents
    /// nest, so what is left to settle is kept in a list.
    pub(super) async fn settle_awaited(
        &self,
        owed: &PendingRegistration,
        settled: &mut u64,
    ) -> std::result::Result<(), SettleError> {
        let mut unsettled: Vec<PendingRegistration> = Vec::new();
        let mut met = RapidHashSet::new();
        met.insert(owed.key());
        loop {
            let next = unsettled.last().unwrap_or(owed);
            match self.waits_for(next).await.map_err(SettleError::Lookup)? {
                None => {
                    let Some(ready) = unsettled.pop() else {
                        return Ok(());
                    };
                    self.settle_followed(owed, ready, settled).await?;
                }
                Some(Wait::Registration(parent))
                    if untried(&parent) && met.insert(parent.key()) =>
                {
                    unsettled.push(*parent);
                }
                Some(wait) => {
                    return Err(SettleError::Held {
                        error: wait.error(next),
                        sendable: self.may_settle(&wait).await.map_err(SettleError::Lookup)?,
                    });
                }
            }
        }
    }

    /// Settle `parent`, which `owed` follows: an error while that holds
    /// `owed` back.
    async fn settle_followed(
        &self,
        owed: &PendingRegistration,
        parent: PendingRegistration,
        settled: &mut u64,
    ) -> std::result::Result<(), SettleError> {
        let also = self
            .creators_delegation(&parent)
            .await
            .map_err(SettleError::Lookup)?;
        let sendable = match self.settle_ready(&parent, also.as_deref()).await {
            Ok(()) => {
                *settled += 1;
                return Ok(());
            }
            // The provider is away for what follows as well.
            Err(SettleError::Provider(error @ Error::ProviderUnavailable(_))) => {
                return Err(SettleError::Provider(error));
            }
            // Refused for good, it holds nothing back.
            Err(SettleError::Provider(Error::CreateNotAuthorized { .. })) => return Ok(()),
            Err(SettleError::Provider(error)) => is_registration_retryable(&parent, &error),
            Err(SettleError::Cleanup(_) | SettleError::Lookup(_)) => true,
            Err(SettleError::Held { sendable, .. }) => sendable,
        };
        Err(SettleError::Held {
            error: Wait::Registration(Box::new(parent)).error(owed),
            sendable,
        })
    }

    /// Whether another pass may settle what `wait` names. A registration
    /// met before and still untried follows itself, which no pass changes.
    async fn may_settle(&self, wait: &Wait) -> Result<bool> {
        match wait {
            Wait::Registration(parent) => {
                Ok(!untried(parent) && self.registration_sendable(parent).await?)
            }
            Wait::Change(change) => Ok(change.state != OwedState::AwaitingAuthority),
        }
    }

    /// Try again the registrations a pass found waiting, now that its changes
    /// are settled. One that is no longer owed leaves `report`'s counts of
    /// those that are.
    pub(super) async fn settle_held(
        &self,
        held: &[Held],
        report: &mut RedriveReport,
    ) -> Result<()> {
        for Held { owed, sendable } in held {
            // One tried before it may have settled this one first.
            if let Some(owed) = self
                .owed(&owed.policy_id, &owed.resource_name, &owed.doc_id)
                .await?
            {
                let also = self.creators_delegation(&owed).await?;
                match self
                    .settle_counted(&owed, also.as_deref(), &mut report.settled)
                    .await
                {
                    Ok(()) => {}
                    Err(SettleError::Provider(Error::ProviderUnavailable(_))) => break,
                    Err(_) => continue,
                }
            }
            report.failed -= 1;
            report.retryable -= u64::from(*sendable);
        }
        Ok(())
    }
}
