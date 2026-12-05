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
use storage::corekv::{Reader, Store, Writer};

use super::{storage_error, ExternalDocumentAcp};
use crate::dac::DocumentACP;
use crate::error::{Error, Result};
use crate::outbox::{OwedAuthority, OwedState};
use crate::pending::PendingRegistration;
use crate::recovery::RecoveryFact;

pub(super) trait RegistrationChange: FnOnce(&mut PendingRegistration) {}

impl<F> RegistrationChange for F where F: FnOnce(&mut PendingRegistration) {}

impl<S> ExternalDocumentAcp<S>
where
    S: Store + 'static,
{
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
        if owed.create_refused() {
            return self.parked_create(owed).await;
        }
        let settled = self.register_and_clear(owed, also).await;
        if let Err(error) = &settled {
            self.note_failure(owed, error).await?;
        }
        settled
    }

    async fn register_and_clear(
        &self,
        owed: &PendingRegistration,
        also: Option<&str>,
    ) -> Result<()> {
        let registered = self
            .provider
            .is_doc_registered(&owed.policy_id, &owed.resource_name, &owed.doc_id)
            .await?;
        let held = registered
            || match owed.submit(self.registrar(owed, also)?.as_ref()).await {
                Ok(()) => false,
                Err(error) if self.held_after_refusal(owed, &error).await => true,
                Err(error) => return Err(error),
            };
        self.registered(owed, held).await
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
        let create_refusal = matches!(error, Error::CreateNotAuthorized { .. })
            && (owed.replica_of.is_none()
                || owed.attempts.saturating_add(1) >= MAX_REPLICA_CREATE_SENDS);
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
            | Error::InvalidRelation(_) => (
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
                self.changed.notify_waiters();
                Ok(())
            }
            // A transaction that changed the record first owns what it says now.
            Err(error) if error.is_txn_conflict() => Ok(()),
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

/// How often a replica's registration refused as a create is sent before it
/// is parked: its creator's own registration may still land, which clears
/// it unsent.
pub(crate) const MAX_REPLICA_CREATE_SENDS: u32 = 3;

impl<S> ExternalDocumentAcp<S>
where
    S: Store + 'static,
{
    /// What a record refused as a create comes to, sending nothing: a
    /// replica's is cleared once the provider holds its object (its
    /// creator's registration landed); any other stays refused.
    pub(super) async fn parked_create(&self, owed: &PendingRegistration) -> Result<()> {
        if owed.replica_of.is_some()
            && self
                .provider
                .is_doc_registered(&owed.policy_id, &owed.resource_name, &owed.doc_id)
                .await?
        {
            return self.registered(owed, true).await;
        }
        Err(owed_create_refusal(owed))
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

    async fn record(gate: &ExternalDocumentAcp<RegolithStore>, owed: &PendingRegistration) {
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
}
