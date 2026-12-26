//! Changes the provider confirmed on a revision that a later term voided,
//! owed again.
//!
//! A Vera deployment runs on every device of its account, one active at a
//! time. When another device takes over without a handover, the blocks the
//! replaced device finalized above the new term's cut are void: a
//! registration or relationship change the provider confirmed there is gone
//! from the deployment, although its record here was settled and deleted.
//! The provider finds such changes and hands them back
//! ([`OweAgain::owe_again`]); each is recorded again exactly as a create or a
//! transaction records it, so the outbox's rules hold for it: a registration
//! is sent before the changes of its document, the changes of one tuple in
//! order, and an owed delete denies its subject from now until it is settled
//! (`proofs/tla/FollowDeployment.tla`).
//!
//! A change is not owed again when a later one of its tuple, or a
//! registration of its document, was owed already before the call: the
//! later record decides what the provider is sent, and sending the older one
//! after it would undo it. Changes of one tuple handed back together are all
//! owed, in their order.
//!
//! The outbox's bounds on unsettled changes are not applied: they bound what
//! callers stage, while these changes were committed and confirmed already,
//! and the provider admits nothing until they are owed, so a full outbox
//! could never drain (the journal bounds how many one switch hands back).

use async_trait::async_trait;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use zanzibar::ZanzibarStore as _;

use super::{ExternalDocumentAcp, RedriveMode};
use crate::create_decision::is_gated;
use crate::error::{Error, Result};
use crate::outbox::{NewOwedChange, OwedAuthority, OwedOp, OwedSubject, OwedTuple, StagedCount};
use crate::owed_create::{asked_names, CreateBasis, MAX_DEPTH};
use crate::pending::{PendingRegistration, PendingRegistrations};
use crate::replica::ReplicaMarkers;
use crate::zanzibar::store::TransactionZanzibarStore;

/// A confirmed submission whose effect the deployment no longer holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoidedEffect {
    /// A document's registration, made as `creator`.
    Registration {
        creator: Did,
        policy_id: String,
        resource: String,
        object: String,
        /// The relationships it was registered with.
        relationships: Vec<crate::DerivedRelationship>,
        /// What the registration was sent under.
        authority: OwedAuthority,
        /// Whether that delegation was bound to this one registration.
        request_bound: bool,
    },
    /// A relationship change.
    Change(NewOwedChange),
}

/// A policy, a resource and an object.
type ObjectName<'a> = (&'a str, &'a str, &'a str);

/// An add owed again.
struct Grant<'a> {
    seq: u64,
    relation: &'a str,
    subject: &'a OwedSubject,
    /// The canonical DID of the one actor it is for.
    actor: Option<Did>,
}

/// What one call owed again so far.
#[derive(Default)]
struct OwedAgain<'a> {
    registrations: RapidHashMap<ObjectName<'a>, &'a [crate::DerivedRelationship]>,
    grants: RapidHashMap<ObjectName<'a>, Vec<Grant<'a>>>,
}

impl<'a> OwedAgain<'a> {
    /// What a registration with `relationships` may have been admitted on:
    /// the effects confirmed before it on every object a create's decision
    /// could reach from it, through the objects one was registered with and
    /// those whose holders were granted a relation on it. A grant to an actor
    /// other than `creator`, or of a relation not `asked` for, admitted
    /// nothing; without `asked`, any relation may have.
    fn basis(
        &self,
        creator: &Did,
        policy_id: &'a str,
        relationships: &'a [crate::DerivedRelationship],
        asked: Option<&RapidHashSet<String>>,
    ) -> CreateBasis {
        let mut basis = CreateBasis::default();
        let mut met = RapidHashSet::new();
        let named = |links: &'a [crate::DerivedRelationship]| {
            links.iter().map(move |link| {
                (
                    policy_id,
                    link.target_resource.as_str(),
                    link.target_doc_id.as_str(),
                )
            })
        };
        let mut names: Vec<ObjectName<'a>> = named(relationships).collect();
        for _ in 0..MAX_DEPTH {
            let mut further = Vec::new();
            for name in names {
                if !met.insert(name) {
                    continue;
                }
                for grant in self.grants.get(&name).into_iter().flatten() {
                    if grant.actor.as_ref().is_some_and(|actor| actor != creator)
                        || asked.is_some_and(|names| !names.contains(grant.relation))
                    {
                        continue;
                    }
                    basis.changes.push(grant.seq);
                    if let OwedSubject::EntitySet {
                        resource, object, ..
                    } = grant.subject
                    {
                        further.push((policy_id, resource.as_str(), object.as_str()));
                    }
                }
                if let Some(relationships) = self.registrations.get(&name) {
                    basis
                        .registrations
                        .push((name.1.to_owned(), name.2.to_owned()));
                    further.extend(named(relationships));
                }
            }
            if further.is_empty() {
                break;
            }
            names = further;
        }
        basis
    }

    /// The relations whose holders were granted something.
    fn usersets(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.grants
            .values()
            .flatten()
            .filter_map(|grant| match grant.subject {
                OwedSubject::EntitySet { relation, .. } => Some(relation.as_str()),
                _ => None,
            })
    }
}

/// Where a provider hands back what a term voided.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait OweAgain: defra_core::thread_bounds::MaybeSendSync {
    /// Record `effects`, in the order the provider confirmed them, as owed
    /// in one transaction. Nothing is recorded when it fails.
    async fn owe_again(&self, effects: &[VoidedEffect]) -> Result<()>;

    /// Submit what is owed, once. Called when the provider takes
    /// submissions again.
    async fn settle_owed(&self);
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl OweAgain for ExternalDocumentAcp {
    async fn owe_again(&self, effects: &[VoidedEffect]) -> Result<()> {
        if effects.is_empty() {
            return Ok(());
        }
        let txn = self.begin(false).await?;
        let view = txn.acpstore();
        view.set_scans_validated(true);
        let registrations = PendingRegistrations::new(&view);
        let markers = ReplicaMarkers::new(&view);
        let policies = TransactionZanzibarStore::new(view.clone());
        let changes = self.owed_changes(&view, StagedCount::new());
        let mut staged = 0u64;
        // Tuples this call owes again, and tuples that already owed a later
        // change before it: an effect of the first kind keeps its place
        // behind the one before it, one of the second kind is passed over.
        let mut owing: Vec<&OwedTuple> = Vec::new();
        let mut superseded: Vec<&OwedTuple> = Vec::new();
        let mut again = OwedAgain::default();
        for effect in effects {
            match effect {
                VoidedEffect::Registration {
                    creator,
                    policy_id,
                    resource,
                    object,
                    relationships,
                    authority,
                    request_bound,
                } => {
                    let registrant = self.provider.canonical_actor(creator);
                    let policy = policies.get_policy(policy_id).await?;
                    let create = policy
                        .as_ref()
                        .and_then(|policy| policy.get_resource(resource))
                        .and_then(|resource| resource.collection_create.as_deref());
                    // A registration the provider held in a collection that
                    // gates creates passed `create`, which only an arrow over
                    // a derived relationship admits, so it carries some: it
                    // is owed again as gated, hidden from its creator too, as
                    // no create of this node decided it now. Under a policy
                    // this node does not hold, any that carries some is.
                    let gated = !relationships.is_empty() && (policy.is_none() || is_gated(create));
                    let after = if gated {
                        let asked = match (&policy, create) {
                            (Some(policy), Some(create)) => {
                                asked_names(policy, create, again.usersets()).ok()
                            }
                            _ => None,
                        };
                        again.basis(&registrant, policy_id, relationships, asked.as_ref())
                    } else {
                        CreateBasis::default()
                    };
                    again.registrations.insert(
                        (policy_id.as_str(), resource.as_str(), object.as_str()),
                        relationships.as_slice(),
                    );
                    if registrations
                        .get(policy_id, resource, object)
                        .await?
                        .is_some()
                    {
                        continue;
                    }
                    let mut pending =
                        PendingRegistration::new(creator.clone(), policy_id, resource, object)
                            .with_relationships(relationships.clone())
                            .gated(gated)
                            .after(after)
                            .with_authority(Ok(authority.clone()), *request_bound);
                    // Made as this node for a peer's document, as the marker
                    // of its unfinished unit says, it is so again.
                    let marker = markers.get(policy_id, resource, object).await?;
                    pending.replica_of = marker
                        .filter(|marker| marker.registrant.as_ref() == Some(&registrant))
                        .map(|marker| marker.creator);
                    registrations.record(&pending).await?;
                }
                VoidedEffect::Change(change) => {
                    let tuple = &change.tuple;
                    if superseded.contains(&tuple) {
                        continue;
                    }
                    if !owing.contains(&tuple) {
                        if changes.tuple(tuple).await?.is_some() {
                            superseded.push(tuple);
                            continue;
                        }
                        owing.push(tuple);
                    }
                    let seq = changes.stage_restored(change.clone()).await?.seq;
                    if change.op == OwedOp::Add {
                        again
                            .grants
                            .entry((
                                tuple.policy_id.as_str(),
                                tuple.resource.as_str(),
                                tuple.object.as_str(),
                            ))
                            .or_default()
                            .push(Grant {
                                seq,
                                relation: tuple.relation.as_str(),
                                subject: &tuple.subject,
                                actor: match &tuple.subject {
                                    OwedSubject::Actor { did } if !did.is_wildcard() => {
                                        Some(self.provider.canonical_actor(did))
                                    }
                                    _ => None,
                                },
                            });
                    }
                }
            }
            staged += 1;
        }
        drop(changes);
        drop(registrations);
        drop(policies);
        drop(view);
        txn.commit()
            .await
            .map_err(|error| Error::Storage(error.to_string()))?;
        self.changed.notify_waiters();
        // The drainer waits for a commit that staged changes; this is one.
        self.wake.wake_now();
        tracing::warn!(
            target: "acp::audit",
            voided = effects.len(),
            owed = staged,
            "ACP submissions a Vera term voided are owed again"
        );
        Ok(())
    }

    async fn settle_owed(&self) {
        if let Err(error) = self.owed_layout().await {
            if matches!(error, Error::LegacyOwedChanges { .. }) {
                tracing::error!(
                    %error,
                    "Owed ACP changes are in a layout this version cannot read"
                );
            } else {
                tracing::warn!(%error, "Could not read owed ACP layout");
                self.schedule_owed_retry(true);
            }
            return;
        }
        // `settle_owed` can be invoked re-entrantly from inside a provider
        // call while an active pass already holds `self.settling` (for example
        // `Follower::check_with` during `is_doc_registered`). Never block on
        // the mutex: schedule the drainer to run a follow-up pass once the
        // active pass releases it.
        let Some(_pass) = self.settling.try_lock() else {
            self.schedule_owed_retry(true);
            return;
        };
        let retry = match self.drain_owed_pass_locked(RedriveMode::StagedOnly).await {
            Ok((registrations, changes, _)) => {
                registrations.wants_another_pass() || changes.wants_another_pass()
            }
            Err(Error::LegacyOwedChanges { .. }) => return,
            Err(error) => {
                tracing::warn!(%error, "Could not drain owed ACP work");
                true
            }
        };
        drop(_pass);
        if retry {
            self.schedule_owed_retry(true);
        }
    }
}

#[cfg(test)]
#[path = "voided_tests.rs"]
mod tests;
