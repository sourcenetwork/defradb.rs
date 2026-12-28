//! Settling the registration a create owes an external provider.
//!
//! The registration is sent as its creator with what its record holds: the
//! node's key for that DID, or the delegation the create carried, presented
//! as it was then. The provider it is sent through is asked first, as a
//! create is asked when it is admitted, whether that lets the node send it
//! ([`DocumentACP::command_authority`]). The bearer the request being
//! served itself carries for the creator is used when it admits the
//! registration; else what the record holds; else a delegation of the
//! creator kept with something else it owes. Nothing a
//! process keeps beside its requests is read: not at start, not for an owed
//! change, and not on behalf of a request that carries no bearer. A registration nothing lets the node send is not
//! sent: its record says it waits for authority, and every failed
//! submission leaves its reason there.

use std::sync::Arc;

use identity::Did;
use rapidhash::RapidHashSet;
use storage::corekv::{Reader, Store, Writer};

use super::settle::MAX_FAILED_SUBMISSIONS;
use super::{storage_error, ExternalDocumentAcp};
use crate::dac::DocumentACP;
use crate::error::{Error, Result};
use crate::outbox::{OwedAuthority, OwedState};
use crate::pending::PendingRegistration;
use crate::recovery::RecoveryFact;

pub(super) enum RegistrationMode<'request> {
    Legacy,
    View,
    Bound(
        &'request [crate::ViewRegistrationAttempt],
        &'request dyn crate::ViewRegistrationDispatch,
    ),
}

impl ExternalDocumentAcp {
    pub(super) async fn register_batch_with_recovery(
        &self,
        identity: &Did,
        objects: &[crate::AcpObject<'_>],
        mode: RegistrationMode<'_>,
    ) -> (
        crate::ViewRegistrationAnswer,
        Vec<crate::ViewRegistrationHandoff>,
    ) {
        let owner = self.provider.canonical_actor(identity);
        let facts: Vec<RecoveryFact> = objects
            .iter()
            .map(|object| {
                RecoveryFact::registered(
                    object.policy_id,
                    object.resource,
                    object.object_id,
                    owner.clone(),
                )
            })
            .collect();
        if let Err(error) = self.recovery_prepare(&facts).await {
            return (
                crate::ViewRegistrationAnswer {
                    result: Err(crate::RegistrationFailure::new(0, error).into()),
                    created: Vec::new(),
                    unattributed: Vec::new(),
                    receipts: Vec::new(),
                },
                Vec::new(),
            );
        }
        let view = !matches!(mode, RegistrationMode::Legacy);
        let (sent, handoffs) = match mode {
            RegistrationMode::Bound(attempts, dispatch) => {
                self.provider
                    .register_bound_view_objects(identity, objects, attempts, dispatch)
                    .await
            }
            RegistrationMode::View => (
                self.provider.register_view_objects(identity, objects).await,
                Vec::new(),
            ),
            RegistrationMode::Legacy => (
                crate::ViewRegistrationAnswer {
                    result: self.provider.register_objects(identity, objects).await,
                    created: Vec::new(),
                    unattributed: Vec::new(),
                    receipts: Vec::new(),
                },
                Vec::new(),
            ),
        };
        if view {
            let created: RapidHashSet<_> = sent.created.iter().copied().collect();
            let unattributed: RapidHashSet<_> = sent.unattributed.iter().copied().collect();
            let answers: Vec<_> = facts
                .iter()
                .enumerate()
                .filter_map(|(index, fact)| {
                    if sent.result.is_ok() {
                        // Every object is usable, even when the call did not create it.
                        Some((fact, true))
                    } else if unattributed.contains(&index) {
                        None
                    } else {
                        Some((fact, created.contains(&index)))
                    }
                })
                .collect();
            self.recovery_answered(&answers).await;
            return (sent, handoffs);
        }
        // The objects before a failure are registered. After a refusal the
        // rest are not: the one refused, and the ones after it that were not
        // tried. A provider that could not be reached may have taken the
        // one it stopped at and every one after it, so their intents stay.
        let (registered, answered) = match &sent.result {
            Ok(()) => (facts.len(), facts.len()),
            Err(Error::Registration(failure)) => {
                let answered = if matches!(failure.error, Error::ProviderUnavailable(_)) {
                    failure.index
                } else {
                    facts.len()
                };
                (failure.index, answered)
            }
            Err(Error::ProviderUnavailable(_)) => (0, 0),
            Err(_) => (0, facts.len()),
        };
        let answers: Vec<(&RecoveryFact, bool)> = facts[..answered.min(facts.len())]
            .iter()
            .enumerate()
            .map(|(index, fact)| (fact, index < registered))
            .collect();
        self.recovery_answered(&answers).await;
        (sent, handoffs)
    }
}

pub(super) trait RegistrationChange: FnOnce(&mut PendingRegistration) {}

impl<F> RegistrationChange for F where F: FnOnce(&mut PendingRegistration) {}

/// Per-create cleanup marker stored while a provider-accepted registration is
/// waiting for local `clear()` to succeed after a transient error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingCleanup {
    owed: PendingRegistration,
    held: bool,
}

/// Why settling an owed registration did not finish.
#[derive(Debug)]
pub(super) enum SettleError {
    /// The provider refused or failed the submission (`note_failure` recorded
    /// the attempt and parked the record when final or exhausted).
    Provider(Error),
    /// The provider already accepted the registration, and clearing the local
    /// owed record failed: always retryable, never counted as a refusal.
    Cleanup(Error),
    /// Asking the provider whether it holds the object failed before anything
    /// was submitted: always retryable, never counted as a submission, so a
    /// record the provider accepted before a restart dropped its cleanup
    /// marker is never parked for a lookup. A `Refused` record is staged
    /// again first, so a later staged-only pass retries it.
    Lookup(Error),
    /// What the registration follows is not settled yet (`held.rs`):
    /// nothing was submitted. `sendable` when another pass may settle that;
    /// otherwise what settles it wakes the drainer.
    Held { error: Error, sendable: bool },
}

impl SettleError {
    pub(super) fn into_error(self) -> Error {
        match self {
            Self::Provider(error)
            | Self::Cleanup(error)
            | Self::Lookup(error)
            | Self::Held { error, .. } => error,
        }
    }
}

impl ExternalDocumentAcp {
    /// Register the owed creator, then clear the record. A provider that
    /// already holds the object keeps its owner: the record is cleared and the
    /// provider decides from then on. A submission that fails leaves its
    /// reason in the record.
    pub(super) async fn settle(&self, owed: &PendingRegistration) -> Result<()> {
        self.settle_with(owed, None).await
    }

    /// [`Self::settle`], where `also` is a delegation of the creator kept
    /// with something else it owes, tried when the record's own authority
    /// no longer serves.
    pub(super) async fn settle_with(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> Result<()> {
        self.settle_outcome(owed, also)
            .await
            .map_err(SettleError::into_error)
    }

    /// [`Self::settle_with`], distinguishing a provider submission failure from
    /// a post-acceptance local cleanup failure.
    pub(super) async fn settle_outcome(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> std::result::Result<(), SettleError> {
        self.settle_counted(owed, also, &mut 0).await
    }

    /// [`Self::settle_outcome`], adding to `settled` every registration it
    /// settled: `owed`, and those it follows, also when `owed` then fails.
    pub(super) async fn settle_counted(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
        settled: &mut u64,
    ) -> std::result::Result<(), SettleError> {
        if let Some(outcome) = self.settled_already(owed).await {
            *settled += u64::from(outcome.is_ok());
            return outcome;
        }
        let registered = self.held_by_provider(owed).await?;
        if !registered {
            self.settle_awaited(owed, settled).await?;
        }
        self.send_and_clear(owed, also, registered).await?;
        *settled += 1;
        Ok(())
    }

    /// [`Self::settle_outcome`] of a registration that follows nothing owed
    /// any more.
    pub(super) async fn settle_ready(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> std::result::Result<(), SettleError> {
        if let Some(outcome) = self.settled_already(owed).await {
            return outcome;
        }
        let registered = self.held_by_provider(owed).await?;
        self.send_and_clear(owed, also, registered).await
    }

    /// What `owed` comes to when it is not sent any more.
    async fn settled_already(
        &self,
        owed: &PendingRegistration,
    ) -> Option<std::result::Result<(), SettleError>> {
        if let Some(held) = self.pending_cleanup_held(owed) {
            return Some(self.finish_accepted_cleanup(owed, held).await);
        }
        if owed.create_refused() {
            return Some(self.parked_create_outcome(owed).await);
        }
        None
    }

    async fn held_by_provider(
        &self,
        owed: &PendingRegistration,
    ) -> std::result::Result<bool, SettleError> {
        match self
            .provider
            .is_doc_registered(&owed.policy_id, &owed.resource_name, &owed.doc_id)
            .await
        {
            Ok(registered) => Ok(registered),
            Err(error)
                if !matches!(error, Error::ProviderUnavailable(_))
                    && is_error_retryable_for_registration(&error) =>
            {
                self.restage_refused(owed)
                    .await
                    .map_err(SettleError::Lookup)?;
                Err(SettleError::Lookup(error))
            }
            Err(error) => {
                self.note_failure(owed, &error)
                    .await
                    .map_err(SettleError::Provider)?;
                Err(SettleError::Provider(error))
            }
        }
    }

    async fn send_and_clear(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
        registered: bool,
    ) -> std::result::Result<(), SettleError> {
        let submitted = async {
            let held = registered
                || match owed.submit(self.registrar(owed, also)?.as_ref()).await {
                    Ok(()) => false,
                    Err(error) if self.held_after_refusal(owed, &error).await => true,
                    Err(error) => return Err(error),
                };
            Ok(held)
        }
        .await;
        let held = match submitted {
            Ok(held) => held,
            Err(error) => {
                self.note_failure(owed, &error)
                    .await
                    .map_err(SettleError::Provider)?;
                return Err(SettleError::Provider(error));
            }
        };
        self.finish_accepted_cleanup(owed, held).await
    }

    /// Clear the local owed record after the provider has accepted (or already
    /// holds) `owed`. Any error here is a cleanup error, never a provider
    /// refusal: record `owed.key()` in the lock-free `pending_cleanup` map and
    /// best-effort re-stage non-create-refused records so automatic
    /// `StagedOnly` passes keep retrying cleanup without parking as refused.
    async fn finish_accepted_cleanup(
        &self,
        owed: &PendingRegistration,
        held: bool,
    ) -> std::result::Result<(), SettleError> {
        match self.registered(owed, held).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.pending_cleanup.insert(
                    owed.key(),
                    PendingCleanup {
                        owed: owed.clone(),
                        held,
                    },
                );
                if !owed.create_refused && owed.state != OwedState::Staged {
                    let _ = self.restage_accepted(owed).await;
                }
                Err(SettleError::Cleanup(error))
            }
        }
    }

    /// The `held` flag recorded for `owed` when the provider already accepted
    /// this exact create (`same_create`) and local cleanup is still pending.
    fn pending_cleanup_held(&self, owed: &PendingRegistration) -> Option<bool> {
        self.pending_cleanup
            .get(&owed.key())
            .filter(|entry| entry.owed.same_create(owed))
            .map(|entry| entry.held)
    }

    /// Whether this exact create (`owed`) was already accepted by the provider
    /// and is awaiting local record cleanup after a transient cleanup failure.
    pub(super) fn is_pending_cleanup(&self, owed: &PendingRegistration) -> bool {
        self.pending_cleanup_held(owed).is_some()
    }

    /// Remove `owed`'s pending-cleanup marker only if the map still holds a
    /// marker for this exact create (`same_create`), never removing a later
    /// create's marker on the same object key.
    fn clear_pending_cleanup(&self, owed: &PendingRegistration) {
        self.pending_cleanup
            .remove_if(&owed.key(), |entry| entry.owed.same_create(owed));
    }

    /// Best-effort re-stage of a previously parked non-create record that the
    /// provider has already accepted, so subsequent `StagedOnly` passes retry
    /// cleanup even across restarts.
    async fn restage_accepted(&self, owed: &PendingRegistration) -> Result<()> {
        let _ = self
            .rewrite(owed, |record| {
                if record == owed && !record.create_refused && record.state != OwedState::Staged {
                    record.restage();
                }
            })
            .await?;
        Ok(())
    }

    /// Whether the provider holds the object `owed` names after it refused
    /// its registration with `error`. Another settler (an access decision, a
    /// redrive, another commit's hook) may register the object between this
    /// one asking and sending, and the provider then refuses the second
    /// registration: the object is held, and the record is cleared as held,
    /// not reported as failed. An unreachable provider is not asked.
    pub(super) async fn held_after_refusal(
        &self,
        owed: &PendingRegistration,
        error: &Error,
    ) -> bool {
        match error {
            Error::DocumentAlreadyRegistered(_) => true,
            Error::ProviderUnavailable(_) => false,
            _ => matches!(
                self.provider
                    .is_doc_registered(&owed.policy_id, &owed.resource_name, &owed.doc_id)
                    .await,
                Ok(true)
            ),
        }
    }

    /// The provider holds the object `owed` names: clear the record. One
    /// `held` by the provider before this node registered it keeps its owner,
    /// and a replica's registration yields to it.
    pub(super) async fn registered(&self, owed: &PendingRegistration, held: bool) -> Result<()> {
        if held {
            self.yield_replica_if_held_elsewhere(owed).await?;
        }
        // An object the provider held already may be another owner's: its
        // registration is this node's to restore only when the provider
        // names the creator.
        let ours = !held || self.owned_by_creator(owed).await?;
        self.clear(owed, ours).await?;
        self.object_changed(&owed.policy_id, &owed.resource_name, &owed.doc_id);
        // No pass was going to come back for what follows a parked one.
        if owed.state != OwedState::Staged {
            self.wake.wake_now();
        }
        Ok(())
    }

    async fn owned_by_creator(&self, owed: &PendingRegistration) -> Result<bool> {
        let owner = self
            .provider
            .get_doc_owner(&owed.policy_id, &owed.resource_name, &owed.doc_id)
            .await?
            .map(|owner| self.provider.canonical_actor(&owner));
        Ok(owner == Some(self.provider.canonical_actor(&owed.creator)))
    }

    /// The provider serving a request that presents `token` for `actor`,
    /// as a delegation bound to one request when `request_bound`, and
    /// nothing else.
    pub(super) fn presenting(
        &self,
        actor: &Did,
        token: Option<&str>,
        request_bound: bool,
    ) -> Arc<dyn DocumentACP> {
        let context = defra_core::RequestContext::default();
        let context = match token {
            Some(token) if request_bound => {
                context.with_request_delegation(actor.to_string(), token.to_owned())
            }
            token => context.with_bearer(Some(actor.to_string()), token.map(str::to_owned)),
        };
        // A provider that binds to no request takes no credentials at all:
        // the one bound to none stands for it, never the one this gate
        // serves a request through.
        self.root
            .bind_request(&context)
            .unwrap_or_else(|| Arc::clone(&self.root))
    }

    /// The provider `owed` is registered through: the first that may send
    /// the registration as its creator, asked as a create is asked when it
    /// is admitted ([`DocumentACP::command_authority`]). The bearer the
    /// request this gate serves itself carries for the creator comes first,
    /// when it admits the registration: the commit's own submission is sent
    /// as its request was. Then what the record holds, then `also`. A
    /// request that carries no bearer for the creator lends nothing. With
    /// none, the refusal of what the record holds.
    fn registrar(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> Result<Arc<dyn DocumentACP>> {
        self.registrar_from(owed, also)
            .map(|(registrar, _)| registrar)
    }

    /// [`Self::registrar`], and whether it is the provider serving this
    /// gate's request with that request's own bearer.
    pub(super) fn registrar_from(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> Result<(Arc<dyn DocumentACP>, bool)> {
        let command = owed.command();
        if self.carries_bearer_for(&owed.creator)
            && self
                .provider
                .command_authority(&owed.creator, command)
                .is_ok()
        {
            return Ok((Arc::clone(&self.provider), true));
        }
        self.recorded_registrar(owed, also)
            .map(|registrar| (registrar, false))
    }

    /// Whether the request this gate serves presents its bearer as bound to
    /// one request, which names one command.
    pub(super) fn serving_binds_one_request(&self) -> bool {
        self.serving
            .as_ref()
            .is_some_and(defra_core::RequestContext::bearer_names_request)
    }

    /// Whether the request this gate serves carries a bearer for `actor`,
    /// under either spelling.
    pub(super) fn carries_bearer_for(&self, actor: &Did) -> bool {
        self.serving.as_ref().is_some_and(|serving| {
            let canonical = self.provider.canonical_actor(actor);
            serving.bearer_token_for(actor.as_str()).is_some()
                || serving.bearer_token_for(canonical.as_str()).is_some()
        })
    }

    /// The provider `owed` is registered through with what is recorded
    /// alone: with its own record, or with `also`. This is what a
    /// submission that serves no request has.
    pub(super) fn recorded_registrar(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> Result<Arc<dyn DocumentACP>> {
        let command = owed.command();
        let recorded = match &owed.authority {
            Some(OwedAuthority::Delegation { token }) => Some(token.as_str()),
            Some(OwedAuthority::NodeKey) | None => None,
        };
        let by_record = self.presenting(&owed.creator, recorded, owed.request_bound);
        let refusal = match by_record.command_authority(&owed.creator, command) {
            Ok(_) => return Ok(by_record),
            Err(refusal) => refusal,
        };
        if let Some(token) = also {
            let by_other = self.presenting(&owed.creator, Some(token), false);
            if by_other.command_authority(&owed.creator, command).is_ok() {
                return Ok(by_other);
            }
        }
        Err(refusal)
    }

    /// Keep, with the record of `owed`, why its submission failed: parked as
    /// waiting for authority when nothing lets the node send it, as refused
    /// when the provider said no, and still staged otherwise. An unreachable
    /// provider says nothing about a registration already parked.
    ///
    /// The note is written only while the record is still the one the
    /// submission was made for. Registrations are not submitted one at a
    /// time, so a submission that fails late would otherwise park again a
    /// registration that was given a fresh credential meanwhile.
    pub(super) async fn note_failure(
        &self,
        owed: &PendingRegistration,
        error: &Error,
    ) -> Result<()> {
        let reason = error.to_string();
        let next_attempts = owed.attempts.saturating_add(1);
        let create_refusal = matches!(error, Error::CreateNotAuthorized { .. })
            && (owed.replica_of.is_none() || next_attempts >= MAX_REPLICA_CREATE_SENDS);
        let (state, counted) = match error {
            Error::OwedAuthorityUnavailable { .. } | Error::DelegationOutsideWindow { .. } => {
                (Some(OwedState::AwaitingAuthority), false)
            }
            Error::ProviderUnavailable(_) => (None, false),
            // Final for a create: the same relationships get the same
            // answer. A replica's registration is made as this node, and
            // the creator's own may still land, so it stays owed until it
            // was sent MAX_REPLICA_CREATE_SENDS times, then is parked.
            Error::CreateNotAuthorized { .. } if create_refusal => (None, true),
            Error::NotOwner { .. }
            | Error::NotManager { .. }
            | Error::PermissionDenied(_)
            | Error::InvalidRelation(_)
            | Error::InvalidPolicy(_)
            | Error::PolicyNotFound(_)
            | Error::ResourceNotFound(_)
            | Error::RelationNotFound { .. } => (
                Some(OwedState::Refused {
                    reason: reason.clone(),
                }),
                true,
            ),
            _ if next_attempts >= MAX_FAILED_SUBMISSIONS => (
                Some(OwedState::Refused {
                    reason: reason.clone(),
                }),
                true,
            ),
            _ => (Some(OwedState::Staged), true),
        };
        let written = self
            .rewrite(owed, |record| {
                if record != owed {
                    return;
                }
                if counted {
                    record.attempts = record.attempts.saturating_add(1);
                }
                if create_refusal {
                    record.refuse_create(reason);
                    return;
                }
                let state = match state {
                    Some(state) => state,
                    None if record.state == OwedState::Staged => OwedState::Staged,
                    None => return,
                };
                record.park(state, reason);
            })
            .await?;
        if written
            .as_ref()
            .is_some_and(PendingRegistration::needs_create_cleanup)
        {
            self.create_cleanup.notify_one();
        }
        // Only a park that was written is reported: the record may have
        // been replaced by another create meanwhile.
        if let Some(parked) = written.filter(|record| {
            record.replica_of.is_some() && record.create_refused() && create_refusal
        }) {
            tracing::warn!(
                target: "acp::audit",
                event = "replica_registration_parked",
                collection = %parked.resource_name,
                doc_id = %parked.doc_id,
                sends = parked.attempts,
                "A replica's registration was refused as a create and is parked until its creator's lands"
            );
        }
        Ok(())
    }

    /// Stage a `Refused` record of `owed` again after its lookup failed.
    ///
    /// Only the startup sweep sends a `Refused` record; once that sweep has
    /// passed its key, a staged-only pass skips it. Staging it again keeps
    /// the retry the failed lookup asks for. A refused create stays as it is:
    /// its refusal is final, and a replica's is retried as it is.
    async fn restage_refused(&self, owed: &PendingRegistration) -> Result<()> {
        if !matches!(owed.state, OwedState::Refused { .. }) || owed.create_refused() {
            return Ok(());
        }
        self.rewrite(owed, |record: &mut PendingRegistration| {
            if *record == *owed {
                record.restage();
            }
        })
        .await?;
        Ok(())
    }

    /// Change the record of `owed` unless it records another create by now.
    /// The record as written, or `None` when it is gone, records another
    /// create, or a transaction that committed meanwhile changed it.
    pub(super) async fn rewrite(
        &self,
        owed: &PendingRegistration,
        change: impl RegistrationChange,
    ) -> Result<Option<PendingRegistration>> {
        let key = owed.key();
        let mut txn = self.store.new_txn(false).await.map_err(storage_error)?;
        let current = txn
            .get(&key)
            .await
            .map_err(storage_error)?
            .map(|bytes| PendingRegistration::decode(&bytes))
            .transpose()?
            .filter(|current| current.same_create(owed));
        let Some(mut record) = current else {
            txn.discard();
            return Ok(None);
        };
        let before = record.clone();
        change(&mut record);
        if record == before {
            txn.discard();
            return Ok(Some(record));
        }
        txn.set(&key, &record.encode()?)
            .await
            .map_err(storage_error)?;
        match txn.commit().await {
            Ok(()) => {
                self.changed.notify_waiters();
                Ok(Some(record))
            }
            Err(error) if error.is_txn_conflict() => Ok(None),
            Err(error) => Err(storage_error(error)),
        }
    }

    /// Clear `owed` unless its record is of another create by now: a record
    /// written again for a re-created document is not this one to clear.
    async fn clear(&self, owed: &PendingRegistration, registered: bool) -> Result<()> {
        let key = owed.key();
        let mut txn = self.store.new_txn(false).await.map_err(storage_error)?;
        let current = txn.get(&key).await.map_err(storage_error)?;
        let unchanged = match current {
            Some(bytes) => PendingRegistration::decode(&bytes)?.same_create(owed),
            None => false,
        };
        if !unchanged {
            txn.discard();
            self.clear_pending_cleanup(owed);
            return Ok(());
        }
        txn.delete(&key).await.map_err(storage_error)?;
        // The registration the provider now holds is kept for a recovery
        // pass, in the commit that clears its record.
        if registered {
            let confirmed = RecoveryFact::registered(
                &owed.policy_id,
                &owed.resource_name,
                &owed.doc_id,
                self.provider.canonical_actor(&owed.creator),
            )
            .confirmed()?;
            txn.set(&confirmed.key, &confirmed.value)
                .await
                .map_err(storage_error)?;
            for intent in &confirmed.unanswered {
                txn.delete(intent).await.map_err(storage_error)?;
            }
        }
        match txn.commit().await {
            Ok(()) => {
                self.clear_pending_cleanup(owed);
                self.changed.notify_waiters();
                Ok(())
            }
            // A transaction that changed the record first owns what it says now.
            Err(error) if error.is_txn_conflict() => {
                self.clear_pending_cleanup(owed);
                Ok(())
            }
            Err(error) => Err(storage_error(error)),
        }
    }

    pub(super) async fn settle_if_owed(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<()> {
        match self.owed(policy_id, resource_name, doc_id).await? {
            Some(owed) => self.settle(&owed).await,
            None => Ok(()),
        }
    }
}

/// Whether `error` alone is a retryable failure for a registration submission
/// (before checking per-record attempt bounds or replica create retries).
pub(crate) fn is_error_retryable_for_registration(error: &Error) -> bool {
    match error {
        Error::ProviderUnavailable(_) => true,
        Error::OwedAuthorityUnavailable { .. }
        | Error::DelegationOutsideWindow { .. }
        | Error::CreateNotAuthorized { .. }
        | Error::NotOwner { .. }
        | Error::NotManager { .. }
        | Error::PermissionDenied(_)
        | Error::InvalidRelation(_)
        | Error::InvalidPolicy(_)
        | Error::PolicyNotFound(_)
        | Error::ResourceNotFound(_)
        | Error::RelationNotFound { .. } => false,
        _ => true,
    }
}

/// Whether `error` on a submission of `owed` leaves the registration staged
/// for another automatic retry (excluding [`Error::ProviderUnavailable`],
/// which stops the pass early and retries the whole outbox after a back-off).
pub(super) fn is_registration_retryable(owed: &PendingRegistration, error: &Error) -> bool {
    let next_attempts = owed.attempts.saturating_add(1);
    match error {
        Error::ProviderUnavailable(_) => true,
        Error::CreateNotAuthorized { .. } => {
            owed.replica_of.is_some() && next_attempts < MAX_REPLICA_CREATE_SENDS
        }
        error if !is_error_retryable_for_registration(error) => false,
        _ => next_attempts < MAX_FAILED_SUBMISSIONS,
    }
}

/// Whether `owed` is a parked create-refused replica whose creator's
/// registration may have landed on the provider (`parked_create` reconciles it
/// by checking `is_doc_registered` without resubmitting a create).
pub(super) fn is_reconcilable_replica_refusal(owed: &PendingRegistration) -> bool {
    owed.create_refused() && owed.replica_of.is_some()
}

/// How often a replica's registration refused as a create is sent before it
/// is parked: its creator's own registration may still land, which clears
/// it unsent.
pub(crate) const MAX_REPLICA_CREATE_SENDS: u32 = 3;

impl ExternalDocumentAcp {
    /// What a record refused as a create comes to, sending nothing: a
    /// replica's is cleared once the provider holds its object (its
    /// creator's registration landed); any other stays refused.
    pub(super) async fn parked_create(&self, owed: &PendingRegistration) -> Result<()> {
        self.parked_create_outcome(owed)
            .await
            .map_err(SettleError::into_error)
    }

    async fn parked_create_outcome(
        &self,
        owed: &PendingRegistration,
    ) -> std::result::Result<(), SettleError> {
        if let Some(held) = self.pending_cleanup_held(owed) {
            return self.finish_accepted_cleanup(owed, held).await;
        }
        if owed.replica_of.is_some()
            && self
                .provider
                .is_doc_registered(&owed.policy_id, &owed.resource_name, &owed.doc_id)
                .await
                .map_err(SettleError::Provider)?
        {
            return self.finish_accepted_cleanup(owed, true).await;
        }
        Err(SettleError::Provider(owed_create_refusal(owed)))
    }

    /// Whether the create `refused` records as refused landed after all:
    /// the provider holds its object for its creator. Registrations are not
    /// submitted one at a time, so one submission of a record can be refused
    /// while another of the same record is registered, and the refusal is
    /// noted before that one clears the record. The record is then cleared
    /// as registered, and its row is not the cleanup's to remove. A provider
    /// that cannot be asked is an error: nothing is removed on a guess.
    pub async fn refused_create_landed(&self, refused: &PendingRegistration) -> Result<bool> {
        let held = self
            .provider
            .is_doc_registered(&refused.policy_id, &refused.resource_name, &refused.doc_id)
            .await?;
        if !held || !self.owned_by_creator(refused).await? {
            return Ok(false);
        }
        self.clear(refused, true).await?;
        self.object_changed(&refused.policy_id, &refused.resource_name, &refused.doc_id);
        Ok(true)
    }
}

/// The refusal a record refused as a create stands for.
fn owed_create_refusal(owed: &PendingRegistration) -> Error {
    let kept = owed.last_error.as_deref().unwrap_or_default();
    let prefix = format!(
        "not authorized to create document {} in its collection: ",
        owed.doc_id
    );
    Error::CreateNotAuthorized {
        doc_id: owed.doc_id.clone(),
        reason: kept.strip_prefix(&prefix).unwrap_or(kept).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use storage::RegolithStore;

    use super::*;
    use crate::identity::Identity;
    use crate::permission::DocumentPermission;

    /// A provider nothing in these tests reaches.
    struct Unreached;

    #[async_trait]
    impl DocumentACP for Unreached {
        async fn register_doc_object(
            &self,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &[crate::DerivedRelationship],
        ) -> Result<()> {
            Ok(())
        }

        async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
            Ok(false)
        }

        async fn check_doc_access(
            &self,
            _: &Identity,
            _: DocumentPermission,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(false)
        }

        async fn add_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn delete_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    fn delegation(token: &str) -> Option<OwedAuthority> {
        Some(OwedAuthority::Delegation {
            token: token.into(),
        })
    }

    #[test]
    fn an_owed_gated_registration_confers_no_ownership_or_access() {
        workers::block_on(async {
            let gate = ExternalDocumentAcp::new(
                Arc::new(Unreached),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:creator").unwrap();
            let owed = PendingRegistration::new(creator.clone(), "policy", "jobs", "child")
                .with_relationships(vec![crate::DerivedRelationship {
                    relation: "node".into(),
                    target_resource: "nodes".into(),
                    target_doc_id: "parent".into(),
                }])
                .gated(true);
            let mut txn = gate.store.new_txn(false).await.unwrap();
            txn.set(&owed.key(), &owed.encode().unwrap()).await.unwrap();
            txn.commit().await.unwrap();

            // Registered for the gate, so never read as public; owned and
            // readable by nobody until the provider holds it.
            assert!(gate
                .is_doc_registered("policy", "jobs", "child")
                .await
                .unwrap());
            assert_eq!(
                gate.get_doc_owner("policy", "jobs", "child").await.unwrap(),
                None
            );
            for permission in [
                DocumentPermission::Read,
                DocumentPermission::Update,
                DocumentPermission::Delete,
            ] {
                assert!(!gate
                    .check_doc_access(
                        &Identity::Authenticated(creator.clone()),
                        permission,
                        "policy",
                        "jobs",
                        "child"
                    )
                    .await
                    .unwrap());
            }
        })
        .unwrap()
    }

    #[test]
    fn a_failure_noted_late_does_not_park_a_registration_given_a_fresh_credential() {
        workers::block_on(async {
            let gate = ExternalDocumentAcp::new(
                Arc::new(Unreached),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let mut submitted = PendingRegistration::new(
                Did::new("did:key:creator").unwrap(),
                "policy",
                "users",
                "bae-1",
            );
            submitted.authority = delegation("old");
            let mut txn = gate.store.new_txn(false).await.unwrap();
            txn.set(&submitted.key(), &submitted.encode().unwrap())
                .await
                .unwrap();
            txn.commit().await.unwrap();

            // While a submission under the old delegation is on its way the
            // creator hands in a fresh one. The old submission then fails.
            let fresh = gate
                .rewrite(&submitted, |record| record.authority = delegation("fresh"))
                .await
                .unwrap()
                .unwrap();
            let lapsed = Error::OwedAuthorityUnavailable {
                actor: "did:key:creator".into(),
                reason: "expired".into(),
            };
            gate.note_failure(&submitted, &lapsed).await.unwrap();
            let kept = gate
                .owed("policy", "users", "bae-1")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(kept, fresh);
            assert_eq!(kept.state, OwedState::Staged);

            // A failure of the submission made for the record as it is now
            // is noted.
            gate.note_failure(&fresh, &lapsed).await.unwrap();
            let parked = gate
                .owed("policy", "users", "bae-1")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(parked.state, OwedState::AwaitingAuthority);
            assert_eq!(parked.authority, delegation("fresh"));
        })
        .unwrap()
    }

    /// A provider that refuses every registration as a create its creator
    /// may not make, and keeps what it was sent.
    #[derive(Default)]
    struct Gating {
        sent: regolith::sync::SegQueue<Vec<crate::DerivedRelationship>>,
        /// Whether the provider holds the object, registered by someone else.
        holds: std::sync::atomic::AtomicBool,
        /// Whether asking if the provider holds the object fails.
        lookup_fails: std::sync::atomic::AtomicBool,
        /// Who the provider names as the object's owner.
        owner: regolith::sync::Atom<Option<Did>>,
    }

    impl Gating {
        /// What was sent since the last call, in order.
        fn take_sent(&self) -> Vec<Vec<crate::DerivedRelationship>> {
            std::iter::from_fn(|| self.sent.pop()).collect()
        }
    }

    #[async_trait]
    impl DocumentACP for Gating {
        fn owed_authority(&self, _: &Did) -> Result<OwedAuthority> {
            Ok(OwedAuthority::NodeKey)
        }

        async fn register_doc_object(
            &self,
            _: &Did,
            _: &str,
            _: &str,
            doc_id: &str,
            relationships: &[crate::DerivedRelationship],
        ) -> Result<()> {
            self.sent.push(relationships.to_vec());
            Err(Error::CreateNotAuthorized {
                doc_id: doc_id.into(),
                reason: "did:key:creator may not create users/bae-1 in its collection".into(),
            })
        }

        async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
            if self.lookup_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Storage("lookup failed transiently".into()));
            }
            Ok(self.holds.load(std::sync::atomic::Ordering::SeqCst))
        }

        async fn get_doc_owner(&self, _: &str, _: &str, _: &str) -> Result<Option<Did>> {
            Ok(self.owner.load_clone())
        }

        async fn check_doc_access(
            &self,
            _: &Identity,
            _: DocumentPermission,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(true)
        }

        async fn add_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn delete_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    fn derived() -> Vec<crate::DerivedRelationship> {
        vec![crate::DerivedRelationship {
            relation: "author".into(),
            target_resource: "authors".into(),
            target_doc_id: "bae-2".into(),
        }]
    }

    async fn record(gate: &ExternalDocumentAcp, owed: &PendingRegistration) {
        let mut txn = gate.store.new_txn(false).await.unwrap();
        txn.set(&owed.key(), &owed.encode().unwrap()).await.unwrap();
        txn.commit().await.unwrap();
    }

    #[test]
    fn a_create_refusal_is_final_and_hides_the_document_from_its_creator() {
        workers::block_on(async {
            let provider = Arc::new(Gating::default());
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:creator").unwrap();
            let owed = PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
                .with_relationships(derived())
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            record(&gate, &owed).await;
            let creator_identity = Identity::Authenticated(creator.clone());
            let reads = || {
                gate.check_doc_access(
                    &creator_identity,
                    DocumentPermission::Read,
                    "policy",
                    "users",
                    "bae-1",
                )
            };
            assert!(reads().await.unwrap(), "the creator reads while it is owed");

            let refused = gate.settle_if_owed("policy", "users", "bae-1").await;
            assert!(
                matches!(refused, Err(Error::CreateNotAuthorized { .. })),
                "{refused:?}"
            );
            assert_eq!(provider.take_sent(), vec![derived()]);
            let kept = gate
                .owed("policy", "users", "bae-1")
                .await
                .unwrap()
                .unwrap();
            assert!(kept.create_refused(), "{kept:?}");
            assert!(!reads().await.unwrap(), "nobody reads a refused create");

            // Sent again it would be refused again: nothing is sent.
            let again = gate.settle_if_owed("policy", "users", "bae-1").await;
            assert!(
                matches!(again, Err(Error::CreateNotAuthorized { .. })),
                "{again:?}"
            );
            let listed = gate
                .settle_all_if_owed(&[crate::AcpObject::new("policy", "users", "bae-1")])
                .await;
            assert!(matches!(
                listed[..],
                [Err(Error::CreateNotAuthorized { .. })]
            ));
            assert!(provider.take_sent().is_empty());
            assert_eq!(
                gate.owed("policy", "users", "bae-1").await.unwrap(),
                Some(kept)
            );
        })
        .unwrap()
    }

    #[test]
    fn a_refused_create_the_provider_holds_for_its_creator_landed() {
        workers::block_on(async {
            let provider = Arc::new(Gating::default());
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:creator").unwrap();
            let owed = PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
                .with_relationships(derived())
                .with_authority(Ok(OwedAuthority::NodeKey), false)
                .gated(true)
                .with_local_create(7);
            record(&gate, &owed).await;
            assert!(gate
                .settle_if_owed("policy", "users", "bae-1")
                .await
                .is_err());
            let refused = gate
                .owed("policy", "users", "bae-1")
                .await
                .unwrap()
                .unwrap();
            assert!(refused.needs_create_cleanup(), "{refused:?}");

            // The provider holds nothing: the refusal stands.
            assert!(!gate.refused_create_landed(&refused).await.unwrap());
            // It holds the object for someone else: the refusal stands.
            provider
                .holds
                .store(true, std::sync::atomic::Ordering::SeqCst);
            provider
                .owner
                .store(Some(Did::new("did:key:other").unwrap()));
            assert!(!gate.refused_create_landed(&refused).await.unwrap());
            assert_eq!(
                gate.owed("policy", "users", "bae-1").await.unwrap(),
                Some(refused.clone())
            );

            // Another submission of the same create was registered: the
            // record is cleared as registered and nothing is left to purge.
            provider.owner.store(Some(creator));
            assert!(gate.refused_create_landed(&refused).await.unwrap());
            assert_eq!(gate.owed("policy", "users", "bae-1").await.unwrap(), None);
        })
        .unwrap()
    }

    #[test]
    fn fresh_authority_cannot_reopen_a_final_create_refusal() {
        workers::block_on(async {
            let provider = Arc::new(Gating::default());
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:creator").unwrap();
            let mut owed = PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
                .gated(true)
                .with_local_create(1)
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            owed.refuse_create("collection denied create".into());
            record(&gate, &owed).await;
            let entry = crate::outbox::OwedRef::Registration {
                policy_id: "policy".into(),
                resource: "users".into(),
                object: "bae-1".into(),
            };
            gate.reauthorize_owed(&creator, &entry).await.unwrap();
            let pending = gate
                .owed("policy", "users", "bae-1")
                .await
                .unwrap()
                .unwrap();
            assert!(pending.needs_create_cleanup());
            assert!(provider.take_sent().is_empty());
        })
        .unwrap();
    }

    #[test]
    fn a_refused_gated_document_stays_hidden_while_it_is_sent_again() {
        workers::block_on(async {
            for reauthorized in [false, true] {
                let provider = Arc::new(Gating::default());
                provider
                    .lookup_fails
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let gate = ExternalDocumentAcp::new(
                    provider.clone(),
                    Arc::new(RegolithStore::in_memory().unwrap()),
                );
                let creator = Did::new("did:key:creator").unwrap();
                let mut owed =
                    PendingRegistration::new(creator.clone(), "policy", "users", "bae-1")
                        .with_relationships(derived())
                        .gated(true)
                        .with_local_create(1)
                        .with_authority(Ok(OwedAuthority::NodeKey), false);
                owed.state = OwedState::Refused {
                    reason: "relation not found".into(),
                };
                record(&gate, &owed).await;
                if reauthorized {
                    let entry = crate::outbox::OwedRef::Registration {
                        policy_id: "policy".into(),
                        resource: "users".into(),
                        object: "bae-1".into(),
                    };
                    let _ = gate.reauthorize_owed(&creator, &entry).await;
                } else {
                    assert!(gate
                        .settle_if_owed("policy", "users", "bae-1")
                        .await
                        .is_err());
                }
                let staged = gate
                    .owed("policy", "users", "bae-1")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(staged.state, OwedState::Staged, "{reauthorized}");
                assert!(!staged.vouches());
                assert!(provider.take_sent().is_empty());
                assert!(
                    !gate
                        .check_doc_access(
                            &Identity::Authenticated(creator),
                            DocumentPermission::Read,
                            "policy",
                            "users",
                            "bae-1",
                        )
                        .await
                        .unwrap(),
                    "reauthorized: {reauthorized}"
                );
            }
        })
        .unwrap()
    }

    #[test]
    fn a_replica_refused_as_a_create_is_parked_after_its_bound() {
        workers::block_on(async {
            let provider = Arc::new(Gating::default());
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let node = Did::new("did:key:node").unwrap();
            let owed = PendingRegistration::new(node, "policy", "users", "bae-1")
                .with_relationships(derived())
                .with_authority(Ok(OwedAuthority::NodeKey), false)
                .for_replica_of(Did::new("did:key:creator").unwrap());
            record(&gate, &owed).await;
            let kept = || async {
                gate.owed("policy", "users", "bae-1")
                    .await
                    .unwrap()
                    .unwrap()
            };
            for _ in 1..MAX_REPLICA_CREATE_SENDS {
                assert!(gate
                    .settle_if_owed("policy", "users", "bae-1")
                    .await
                    .is_err());
                assert_eq!(kept().await.state, OwedState::Staged);
                assert!(!kept().await.create_refused());
            }
            assert!(gate
                .settle_if_owed("policy", "users", "bae-1")
                .await
                .is_err());
            assert!(kept().await.create_refused(), "parked at its bound");
            assert_eq!(
                provider.take_sent().len(),
                MAX_REPLICA_CREATE_SENDS as usize
            );

            // Parked, it is not sent again; once its creator's registration
            // lands it is cleared, unsent.
            assert!(gate
                .settle_if_owed("policy", "users", "bae-1")
                .await
                .is_err());
            provider
                .holds
                .store(true, std::sync::atomic::Ordering::SeqCst);
            gate.settle_if_owed("policy", "users", "bae-1")
                .await
                .unwrap();
            assert!(provider.take_sent().is_empty());
            assert_eq!(gate.owed("policy", "users", "bae-1").await.unwrap(), None);
        })
        .unwrap()
    }

    /// A provider that already holds the document, whose post-acceptance
    /// owner check fails with a storage error until `fail_cleanup` is cleared.
    struct FailingCleanup {
        fail_cleanup: std::sync::atomic::AtomicBool,
        register_calls: std::sync::atomic::AtomicUsize,
        creator: Did,
    }

    #[async_trait::async_trait]
    impl DocumentACP for FailingCleanup {
        async fn register_doc_object(
            &self,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &[crate::DerivedRelationship],
        ) -> Result<()> {
            self.register_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
            Ok(true)
        }

        async fn get_doc_owner(&self, _: &str, _: &str, _: &str) -> Result<Option<Did>> {
            if self.fail_cleanup.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Storage("disk busy during cleanup".into()));
            }
            Ok(Some(self.creator.clone()))
        }

        async fn check_doc_access(
            &self,
            _: &Identity,
            _: DocumentPermission,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(false)
        }

        async fn add_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn delete_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(false)
        }

        async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn repeated_cleanup_storage_errors_after_acceptance_never_park_the_registration() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator").unwrap();
            let provider = Arc::new(FailingCleanup {
                fail_cleanup: std::sync::atomic::AtomicBool::new(true),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let mut owed = PendingRegistration::new(creator, "policy", "users", "bae-cleanup")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            owed.attempts = MAX_FAILED_SUBMISSIONS - 1;
            record(&gate, &owed).await;

            // Even starting one attempt short of MAX_FAILED_SUBMISSIONS,
            // repeated post-acceptance cleanup failures never increment
            // attempts, never park the registration as Refused, and keep
            // asking for another retry pass.
            for _ in 0..(MAX_FAILED_SUBMISSIONS + 2) {
                let report = gate.redrive_staged_registrations().await.unwrap();
                assert_eq!(report.settled, 0);
                assert_eq!(report.failed, 1);
                assert_eq!(report.retryable, 1);
                assert!(report.wants_another_pass());
                let kept = gate
                    .owed("policy", "users", "bae-cleanup")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(kept.state, OwedState::Staged);
                assert_eq!(kept.attempts, MAX_FAILED_SUBMISSIONS - 1);
            }

            // Once cleanup succeeds, the record clears without resubmitting.
            provider
                .fail_cleanup
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let report = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(report.settled, 1);
            assert_eq!(report.failed, 0);
            assert!(!report.wants_another_pass());
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0,
                "already-held registration is cleared without resubmitting"
            );
            assert_eq!(
                gate.owed("policy", "users", "bae-cleanup").await.unwrap(),
                None
            );
        })
        .unwrap()
    }

    #[test]
    fn a_previously_refused_registration_accepted_at_startup_retries_cleanup_under_staged_only() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator").unwrap();
            let provider = Arc::new(FailingCleanup {
                fail_cleanup: std::sync::atomic::AtomicBool::new(true),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let mut owed = PendingRegistration::new(creator, "policy", "users", "bae-refused-ok")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            owed.park(
                OwedState::Refused {
                    reason: "earlier refusal".into(),
                },
                "earlier refusal".into(),
            );
            record(&gate, &owed).await;

            // Startup `redrive_owed` sees the provider now holds it, then
            // local cleanup fails transiently. The record must NOT stay
            // skipped by automatic `StagedOnly` passes.
            let startup = gate.redrive_owed().await.unwrap();
            assert_eq!(startup.settled, 0);
            assert_eq!(startup.failed, 1);
            assert_eq!(startup.retryable, 1);
            assert!(startup.wants_another_pass());
            assert_eq!(gate.owed_count().await.unwrap().retryable_registrations, 1);

            // Once cleanup recovers, automatic `redrive_staged_registrations`
            // clears the record without resubmitting.
            provider
                .fail_cleanup
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let retry = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(retry.settled, 1);
            assert_eq!(retry.failed, 0);
            assert!(!retry.wants_another_pass());
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            assert_eq!(gate.owed_count().await.unwrap().total(), 0);
        })
        .unwrap()
    }

    /// A provider that reports `is_doc_registered` from `holds`, tracks
    /// `register_calls` and `grants`, and can inject cleanup failures in
    /// `get_doc_owner`.
    struct ReplicaReconcileProvider {
        holds: std::sync::atomic::AtomicBool,
        fail_cleanup: std::sync::atomic::AtomicBool,
        register_calls: std::sync::atomic::AtomicUsize,
        grants: std::sync::atomic::AtomicUsize,
        creator: Did,
    }

    #[async_trait::async_trait]
    impl DocumentACP for ReplicaReconcileProvider {
        async fn register_doc_object(
            &self,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &[crate::DerivedRelationship],
        ) -> Result<()> {
            self.register_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(Error::CreateNotAuthorized {
                doc_id: "bae-replica".into(),
                reason: "replica may not create".into(),
            })
        }

        async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
            Ok(self.holds.load(std::sync::atomic::Ordering::SeqCst))
        }

        async fn get_doc_owner(&self, _: &str, _: &str, _: &str) -> Result<Option<Did>> {
            if self.fail_cleanup.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Storage("disk busy during replica cleanup".into()));
            }
            Ok(Some(self.creator.clone()))
        }

        async fn check_doc_access(
            &self,
            _: &Identity,
            _: DocumentPermission,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(false)
        }

        async fn add_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            self.grants
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(true)
        }

        async fn delete_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(true)
        }

        async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_parked_create_replica_reconciles_under_staged_only_and_unblocks_staged_grants() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator").unwrap();
            let node = Did::new("did:key:node").unwrap();
            let reader = Did::new("did:key:reader").unwrap();
            let provider = Arc::new(ReplicaReconcileProvider {
                holds: std::sync::atomic::AtomicBool::new(false),
                fail_cleanup: std::sync::atomic::AtomicBool::new(false),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                grants: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );

            // Doc 1: create-refused replica with a staged relationship grant.
            let mut replica_for_grant =
                PendingRegistration::new(node.clone(), "policy", "users", "bae-replica-grant")
                    .with_relationships(derived())
                    .with_authority(Ok(OwedAuthority::NodeKey), false)
                    .for_replica_of(creator.clone());
            replica_for_grant.attempts = MAX_REPLICA_CREATE_SENDS;
            replica_for_grant.refuse_create("replica may not create".into());
            record(&gate, &replica_for_grant).await;

            // Stage a grant on Doc 1 behind its create-refused replica record.
            let txn = gate.begin(false).await.unwrap();
            let view = txn.acpstore();
            view.set_scans_validated(true);
            let changes = gate.owed_changes(&view, crate::outbox::StagedCount::new());
            changes
                .stage(crate::outbox::NewOwedChange {
                    txn: None,
                    tuple: crate::outbox::OwedTuple {
                        policy_id: "policy".into(),
                        resource: "users".into(),
                        object: "bae-replica-grant".into(),
                        relation: "reader".into(),
                        subject: crate::outbox::OwedSubject::Actor { did: reader },
                    },
                    op: crate::outbox::OwedOp::Add,
                    actor: creator.clone(),
                    authority: OwedAuthority::NodeKey,
                    authority_checked: true,
                })
                .await
                .unwrap();
            drop(changes);
            drop(view);
            txn.commit().await.unwrap();

            // Doc 2: standalone create-refused replica (reconciled via StagedOnly).
            let mut replica_only =
                PendingRegistration::new(node, "policy", "users", "bae-replica-only")
                    .with_relationships(derived())
                    .with_authority(Ok(OwedAuthority::NodeKey), false)
                    .for_replica_of(creator);
            replica_only.attempts = MAX_REPLICA_CREATE_SENDS;
            replica_only.refuse_create("replica may not create".into());
            record(&gate, &replica_only).await;

            // Before the creator registers either doc, neither pass resubmits
            // a create or asks for another backoff retry pass.
            let before_reg = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(before_reg.settled, 0);
            assert_eq!(before_reg.retryable, 0);
            assert!(!before_reg.wants_another_pass());
            let before_chg = gate
                .settle_owed_changes_once(crate::OwedScope::All)
                .await
                .unwrap();
            assert_eq!(before_chg.settled, 0);
            assert_eq!(before_chg.left, 1);
            assert!(!before_chg.wants_another_pass());
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );

            // Once the creator's registration lands on the provider:
            // 1. `register_first` inside `settle_owed_changes_once` reconciles
            //    Doc 1's replica record without resubmitting and settles the grant.
            provider
                .holds
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let after_chg = gate
                .settle_owed_changes_once(crate::OwedScope::All)
                .await
                .unwrap();
            assert_eq!(after_chg.settled, 1);
            assert_eq!(provider.grants.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(
                gate.owed("policy", "users", "bae-replica-grant")
                    .await
                    .unwrap(),
                None
            );

            // 2. `StagedOnly` reconciles Doc 2's replica record without resubmitting.
            let after_reg = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(after_reg.settled, 1);
            assert_eq!(after_reg.failed, 0);
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            assert_eq!(gate.owed_count().await.unwrap().total(), 0);
        })
        .unwrap()
    }

    #[test]
    fn parked_create_cleanup_failure_retains_pending_cleanup_and_retries_under_staged_only() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator").unwrap();
            let node = Did::new("did:key:node").unwrap();
            let provider = Arc::new(ReplicaReconcileProvider {
                holds: std::sync::atomic::AtomicBool::new(true),
                fail_cleanup: std::sync::atomic::AtomicBool::new(true),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                grants: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );

            let mut replica =
                PendingRegistration::new(node, "policy", "users", "bae-replica-cleanup")
                    .with_relationships(derived())
                    .with_authority(Ok(OwedAuthority::NodeKey), false)
                    .for_replica_of(creator);
            replica.attempts = MAX_REPLICA_CREATE_SENDS;
            replica.refuse_create("replica may not create".into());
            record(&gate, &replica).await;

            // `parked_create` sees the creator registered the doc, then local
            // cleanup fails transiently: `pending_cleanup` retains it and
            // reports retryable work while keeping `create_refused` intact.
            let failed = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(failed.settled, 0);
            assert_eq!(failed.failed, 1);
            assert_eq!(failed.retryable, 1);
            assert!(failed.wants_another_pass());
            assert_eq!(gate.owed_count().await.unwrap().retryable_registrations, 1);
            let kept = gate
                .owed("policy", "users", "bae-replica-cleanup")
                .await
                .unwrap()
                .unwrap();
            assert!(kept.create_refused(), "create_refused flag stays intact");
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );

            // Once cleanup recovers, the next `StagedOnly` pass clears it.
            provider
                .fail_cleanup
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let cleared = gate.redrive_staged_registrations().await.unwrap();
            assert_eq!(cleared.settled, 1);
            assert_eq!(cleared.failed, 0);
            assert!(!cleared.wants_another_pass());
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            assert_eq!(gate.owed_count().await.unwrap().total(), 0);
        })
        .unwrap()
    }

    #[test]
    fn pending_cleanup_marker_is_scoped_to_create_identity() {
        workers::block_on(async {
            let creator_a = Did::new("did:key:creator-a").unwrap();
            let creator_b = Did::new("did:key:creator-b").unwrap();
            let provider = Arc::new(ReplicaReconcileProvider {
                holds: std::sync::atomic::AtomicBool::new(true),
                fail_cleanup: std::sync::atomic::AtomicBool::new(true),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                grants: std::sync::atomic::AtomicUsize::new(0),
                creator: creator_a.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );

            // Create A is accepted by the provider and fails local cleanup,
            // leaving a cleanup marker bound to create A.
            let create_a = PendingRegistration::new(creator_a, "policy", "users", "bae-same-key")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            record(&gate, &create_a).await;
            let err = gate.settle_outcome(&create_a, None).await.unwrap_err();
            assert!(matches!(err, SettleError::Cleanup(_)));
            assert!(gate.is_pending_cleanup(&create_a));

            // A later create B on the SAME object key parked as `Refused` must
            // NOT inherit create A's cleanup marker.
            let mut create_b =
                PendingRegistration::new(creator_b, "policy", "users", "bae-same-key")
                    .with_authority(Ok(OwedAuthority::NodeKey), false);
            create_b.attempts = MAX_FAILED_SUBMISSIONS;
            create_b.state = OwedState::Refused {
                reason: "final refusal on B".into(),
            };
            create_b.last_error = Some("final refusal on B".into());
            record(&gate, &create_b).await;

            assert!(
                !gate.is_pending_cleanup(&create_b),
                "later create B must not inherit create A's cleanup marker"
            );
            let count = gate.owed_count().await.unwrap();
            assert_eq!(count.retryable_registrations, 0);
            assert_eq!(count.parked_registrations, 1);

            // If create B subsequently fails its own cleanup, clearing create A
            // (which sees `!unchanged`) must NOT erase create B's marker.
            let err_b = gate
                .finish_accepted_cleanup(&create_b, true)
                .await
                .unwrap_err();
            assert!(matches!(err_b, SettleError::Cleanup(_)));
            assert!(gate.is_pending_cleanup(&create_b));
            gate.clear(&create_a, true).await.unwrap();
            assert!(
                gate.is_pending_cleanup(&create_b),
                "clearing superseded create A must not erase create B's cleanup marker"
            );
        })
        .unwrap()
    }

    /// Provider whose `is_doc_registered` and `get_doc_owner` can both fail
    /// with transient storage/lookup errors once the doc is already held.
    struct LookupFailAfterAccept {
        fail_lookup: std::sync::atomic::AtomicBool,
        is_doc_registered_calls: std::sync::atomic::AtomicUsize,
        register_calls: std::sync::atomic::AtomicUsize,
        creator: Did,
    }

    #[async_trait::async_trait]
    impl DocumentACP for LookupFailAfterAccept {
        async fn register_doc_object(
            &self,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &[crate::DerivedRelationship],
        ) -> Result<()> {
            self.register_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
            self.is_doc_registered_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail_lookup.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Storage("lookup failed transiently".into()));
            }
            Ok(true)
        }

        async fn get_doc_owner(&self, _: &str, _: &str, _: &str) -> Result<Option<Did>> {
            if self.fail_lookup.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Storage("owner lookup failed transiently".into()));
            }
            Ok(Some(self.creator.clone()))
        }

        async fn check_doc_access(
            &self,
            _: &Identity,
            _: DocumentPermission,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(false)
        }

        async fn add_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(true)
        }

        async fn delete_actor_relationship(
            &self,
            _: &Did,
            _: &Did,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<bool> {
            Ok(true)
        }

        async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn pending_cleanup_retry_does_not_charge_provider_lookup_errors_as_submission_attempts() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator-lookup").unwrap();
            let provider = Arc::new(LookupFailAfterAccept {
                fail_lookup: std::sync::atomic::AtomicBool::new(false),
                is_doc_registered_calls: std::sync::atomic::AtomicUsize::new(0),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );

            let owed = PendingRegistration::new(creator, "policy", "users", "bae-cleanup-lookup")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            record(&gate, &owed).await;

            // Simulate acceptance (`held = true`) whose initial cleanup failed.
            provider
                .fail_lookup
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let initial = gate.finish_accepted_cleanup(&owed, true).await.unwrap_err();
            assert!(matches!(initial, SettleError::Cleanup(_)));

            // Repeat retries more than `MAX_FAILED_SUBMISSIONS` times while
            // both `is_doc_registered` and `get_doc_owner` fail: every retry
            // must return `SettleError::Cleanup`, skip `is_doc_registered`,
            // never call `register_doc_object`, never increment `attempts`, and
            // never park as `Refused`.
            for _ in 0..(MAX_FAILED_SUBMISSIONS + 2) {
                let err = gate.settle_outcome(&owed, None).await.unwrap_err();
                assert!(
                    matches!(err, SettleError::Cleanup(_)),
                    "post-acceptance lookup error must stay SettleError::Cleanup"
                );
            }
            assert_eq!(
                provider
                    .is_doc_registered_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            let kept = gate
                .owed("policy", "users", "bae-cleanup-lookup")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(kept.attempts, 0);
            assert_eq!(kept.state, OwedState::Staged);

            // Once lookups recover, cleanup finishes cleanly.
            provider
                .fail_lookup
                .store(false, std::sync::atomic::Ordering::SeqCst);
            gate.settle_outcome(&owed, None).await.unwrap();
            assert!(gate
                .owed("policy", "users", "bae-cleanup-lookup")
                .await
                .unwrap()
                .is_none());
            assert!(!gate.is_pending_cleanup(&owed));
        })
        .unwrap()
    }

    #[test]
    fn a_lookup_error_before_submitting_is_not_charged_and_never_parks_the_registration() {
        workers::block_on(async {
            let creator = Did::new("did:key:creator-restart-lookup").unwrap();
            let provider = Arc::new(LookupFailAfterAccept {
                fail_lookup: std::sync::atomic::AtomicBool::new(true),
                is_doc_registered_calls: std::sync::atomic::AtomicUsize::new(0),
                register_calls: std::sync::atomic::AtomicUsize::new(0),
                creator: creator.clone(),
            });
            // A fresh gate over a store that still owes a registration the
            // provider already holds: a restart lost its cleanup marker.
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let owed = PendingRegistration::new(creator, "policy", "users", "bae-restart-lookup")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            record(&gate, &owed).await;
            assert!(!gate.is_pending_cleanup(&owed));

            // Asking whether the provider holds the object fails more often
            // than a submission may: nothing is submitted, nothing is charged,
            // and the record stays staged for the next pass.
            for _ in 0..(MAX_FAILED_SUBMISSIONS + 2) {
                let current = gate
                    .owed("policy", "users", "bae-restart-lookup")
                    .await
                    .unwrap()
                    .unwrap();
                let err = gate.settle_outcome(&current, None).await.unwrap_err();
                assert!(matches!(err, SettleError::Lookup(_)), "{err:?}");
            }
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
            let kept = gate
                .owed("policy", "users", "bae-restart-lookup")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(kept.attempts, 0);
            assert_eq!(kept.state, OwedState::Staged);
            assert!(gate.registration_sendable(&kept).await.unwrap());

            // Once lookups recover, the held registration clears unsent.
            provider
                .fail_lookup
                .store(false, std::sync::atomic::Ordering::SeqCst);
            gate.settle_outcome(&kept, None).await.unwrap();
            assert!(gate
                .owed("policy", "users", "bae-restart-lookup")
                .await
                .unwrap()
                .is_none());
            assert_eq!(
                provider
                    .register_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                0
            );
        })
        .unwrap()
    }
}
