//! Joining a branchable collection whose object another identity owns:
//! `defra.acp.branchable.join_existing`.
//!
//! A join adds the collection only when the provider holds its object live
//! under the owner the caller expects, and writes nothing on the provider. A
//! provider that joins the transaction is read inside it, on validated reads.
//! One that cannot is read at the edge, and its answer is used only for the
//! request it was read for ([`query::txn::CollectionEvidenceKey`]).
//! `proofs/lean/BranchableCollectionRegistration.lean` proves the decision and
//! `proofs/tla/BranchableCollectionJoin.tla` models the steps.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use defra_core::RequestContext;
use identity::Did;
use query::prepared::PreparedInputRequest;
use query::txn::{CollectionEvidenceKey, OwnerAnswer, JOIN_EXISTING};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;

use crate::txn::DbTxn;

/// Why a join was refused. Each text is what the caller reads.
#[derive(Debug, thiserror::Error)]
pub enum JoinCollectionError {
    /// The request names no owner.
    #[error("joining an existing collection requires the DID of its owner")]
    MissingOwner,
    /// The owner is not a DID.
    #[error("joining an existing collection requires the DID of its owner: {0}")]
    InvalidOwner(String),
    /// The owner is every identity at once.
    #[error("joining an existing collection requires one owner DID, not a wildcard")]
    WildcardOwner,
    /// The node runs no document access control, so nothing could be verified.
    #[error("joining an existing collection requires document access control")]
    NoDocumentAcp,
    /// Nobody asks.
    #[error("joining an existing collection requires an identity")]
    NoIdentity,
    /// A declared collection has no collection object to join.
    #[error("joining an existing collection requires @branchable and @policy. Name: {0}")]
    NotEligible(String),
    /// The provider holds no live object under the expected owner. The text
    /// names only what the caller sent.
    #[error("cannot join collection {name}: no live collection object owned by {expected_owner} under policy {policy}, resource {resource}")]
    NotVerified {
        name: String,
        expected_owner: String,
        policy: String,
        resource: String,
    },
    /// The owner's registration may still be on its way: the caller may retry.
    #[error("cannot join collection {0} yet: its owner's registration is not certified")]
    NotCertified(String),
    /// The provider's answers changed each time they were read again.
    #[error("the collection objects kept changing while they were joined: transaction conflict. Please retry")]
    Unsettled,
    /// The provider says it joins transactions and gave this one no view, so
    /// its answer would be neither validated nor confirmed.
    #[error("joining an existing collection requires transaction-bound authorization, which the document ACP provider did not give")]
    Unbound,
    /// The provider could not answer; its own error is kept.
    #[error(transparent)]
    Provider(acp::Error),
}

impl JoinCollectionError {
    fn refusal(self) -> crate::Error {
        crate::Error::AddCollection(super::AddCollectionError::Join(self))
    }
}

/// One collection object a join verifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinTarget {
    name: String,
    policy_id: String,
    resource_name: String,
    collection_id: String,
}

/// A join request: who asks, the owner it expects, and the provider asked.
#[derive(Clone)]
pub(crate) struct Join {
    acp: Arc<dyn DocumentACP>,
    caller: Did,
    expected_owner: Did,
    bearer: Option<String>,
}

/// What verifying a join's collections in a transaction gave.
pub(crate) enum JoinCheck {
    /// Every collection object is live under the expected owner. The answers
    /// a remote provider gave come back for the transaction to keep.
    Verified(Vec<OwnerAnswer>),
    /// A remote provider has not been asked for these yet.
    Missing(Vec<PreparedInputRequest>),
}

/// The answers a remote provider gave one join request, by the exact request
/// each was read for, and the ones its latest round read again unchanged.
///
/// A confirmation belongs to one attempt: the round that gave it is the last
/// thing read before that attempt, and the attempt that takes it spends it.
/// An attempt that runs again after a lost commit, or after its SDL was
/// prepared again, finds none and has every answer read once more.
#[derive(Clone, Default)]
pub(crate) struct JoinEvidence {
    answers: RapidHashMap<PreparedInputRequest, Arc<[u8]>>,
    confirmed: RapidHashSet<PreparedInputRequest>,
    spent: Arc<AtomicBool>,
}

impl JoinEvidence {
    fn answer(&self, request: &PreparedInputRequest) -> Option<Arc<[u8]>> {
        self.answers.get(request).cloned()
    }

    /// Take the confirmation of `answers` for the attempt that is about to
    /// commit on them: whether the latest round read every one of them again
    /// unchanged and no attempt took that round before.
    pub(crate) fn take_confirmation(&self, answers: &[OwnerAnswer]) -> bool {
        answers
            .iter()
            .all(|(request, _)| self.confirmed.contains(request))
            && !self.spent.swap(true, Ordering::SeqCst)
    }

    /// These answers with no confirmation: what an attempt that failed
    /// leaves the next one.
    pub(crate) fn unconfirmed(&self) -> Self {
        Self {
            answers: self.answers.clone(),
            ..Self::default()
        }
    }

    /// Ask the provider for `requests`, at the edge, as one round. An answer
    /// that is the one already held is confirmed; any other replaces it,
    /// unconfirmed. A confirmation of an earlier round does not outlive it.
    pub(crate) async fn observe(
        &mut self,
        join: &Join,
        requests: Vec<PreparedInputRequest>,
    ) -> crate::Result<()> {
        let mut confirmed = RapidHashSet::new();
        for request in requests {
            let answer = query::txn::observe_collection_registration(&join.acp, &request)
                .await
                .map_err(|error| JoinCollectionError::Provider(error).refusal())?;
            if self.answer(&request).is_some_and(|held| held == answer) {
                confirmed.insert(request.clone());
            }
            self.answers.insert(request, answer);
        }
        self.confirmed = confirmed;
        self.spent = Arc::new(AtomicBool::new(false));
        Ok(())
    }
}

/// The provider rounds one join may take. The rounds a stable provider needs
/// are not retries and are never refused; every round past them is one
/// conflict retry, from the engine's one retry policy.
pub(crate) struct JoinRounds {
    mandatory: u32,
    retries: u32,
}

impl JoinRounds {
    /// `mandatory` rounds, then one per retry `max_attempts` allows.
    pub(crate) fn new(mandatory: u32, max_attempts: u32) -> Self {
        Self {
            mandatory,
            retries: max_attempts.saturating_sub(1),
        }
    }

    /// Take the next round, or refuse a provider whose answers keep changing.
    pub(crate) fn take(&mut self) -> Result<(), JoinCollectionError> {
        let left = match self.mandatory {
            0 => &mut self.retries,
            _ => &mut self.mandatory,
        };
        *left = left.checked_sub(1).ok_or(JoinCollectionError::Unsettled)?;
        Ok(())
    }
}

impl Join {
    /// The join `context` asks for, when it asks for one, its arguments
    /// checked in the requirement's order: its owner must be one DID, then
    /// the node must run document access control, then somebody must ask. The
    /// caller's identity is read only third, so a malformed or missing one
    /// never hides a refused owner or a node without document access control.
    pub(crate) fn of(
        context: &RequestContext,
        acp: Option<&Arc<dyn DocumentACP>>,
    ) -> Result<Option<Self>, super::AddCollectionError> {
        let Some(owner) = context.join_expected_owner() else {
            return Ok(None);
        };
        let refused = super::AddCollectionError::Join;
        let expected_owner = Self::expected_owner(owner).map_err(refused)?;
        let acp = acp.ok_or_else(|| refused(JoinCollectionError::NoDocumentAcp))?;
        let caller = crate::database::DB::creator_of(context)?
            .filter(|caller| !caller.is_wildcard())
            .ok_or_else(|| refused(JoinCollectionError::NoIdentity))?;
        Ok(Some(Self {
            acp: acp::bound_to_request(acp, context),
            bearer: context.bearer_token_for(caller.as_str()),
            caller,
            expected_owner,
        }))
    }

    /// The one DID `owner` names.
    fn expected_owner(owner: &str) -> Result<Did, JoinCollectionError> {
        let owner = owner.trim();
        if owner.is_empty() {
            return Err(JoinCollectionError::MissingOwner);
        }
        if owner == "*" {
            return Err(JoinCollectionError::WildcardOwner);
        }
        let expected_owner = Did::new(owner)
            .map_err(|error| JoinCollectionError::InvalidOwner(error.to_string()))?;
        if expected_owner.is_wildcard() {
            return Err(JoinCollectionError::WildcardOwner);
        }
        Ok(expected_owner)
    }

    /// The collection objects to verify among `collections`: every one the
    /// SDL declares, each branchable and under a policy. The types the node
    /// generates beside a declared collection have no object and are not
    /// counted.
    pub(crate) fn targets<'a, I>(collections: I) -> Result<Vec<JoinTarget>, JoinCollectionError>
    where
        I: IntoIterator<Item = &'a CollectionVersion>,
    {
        collections
            .into_iter()
            .filter(|collection| collection.chunk_of.is_none())
            .map(|collection| match &collection.policy {
                Some(policy) if collection.is_branchable => Ok(JoinTarget {
                    name: collection.name.clone(),
                    policy_id: policy.id.clone(),
                    resource_name: policy.resource_name.clone(),
                    collection_id: collection.collection_id.clone(),
                }),
                _ => Err(JoinCollectionError::NotEligible(collection.name.clone())),
            })
            .collect()
    }

    /// The request `target`'s observation is read for, at the home its policy
    /// is decided at now.
    fn request(&self, target: &JoinTarget) -> PreparedInputRequest {
        let home = self.acp.policy_home(&target.policy_id);
        CollectionEvidenceKey {
            policy_id: &target.policy_id,
            resource_name: &target.resource_name,
            collection_id: &target.collection_id,
            caller: self.caller.as_str(),
            mode: JOIN_EXISTING,
            expected_owner: Some(self.expected_owner.as_str()),
            provider_home: &home,
        }
        .request(self.bearer.as_deref())
    }

    fn decide(
        &self,
        target: &JoinTarget,
        observation: &acp::RegistrationObservation,
    ) -> Result<(), JoinCollectionError> {
        let expected = self.acp.canonical_actor(&self.expected_owner);
        let refused = match acp::decide_join(&expected, observation) {
            // An answer of another home than the policy's verifies nothing.
            Ok(()) if observation.home == self.acp.policy_home(&target.policy_id) => return Ok(()),
            Ok(()) => acp::JoinRefusal::NotVerified,
            Err(refused) => refused,
        };
        Err(match refused {
            acp::JoinRefusal::RetryLater => JoinCollectionError::NotCertified(target.name.clone()),
            acp::JoinRefusal::NotVerified => JoinCollectionError::NotVerified {
                name: target.name.clone(),
                expected_owner: self.expected_owner.to_string(),
                policy: target.policy_id.clone(),
                resource: target.resource_name.clone(),
            },
        })
    }

    /// Verify every one of `targets` in `txn`. A provider that joins the
    /// transaction is read in it, so an archive, a transfer or a registration
    /// that commits first aborts the attempt. Any other is decided from
    /// `evidence`, the answers read at the edge for exactly these requests.
    pub(crate) async fn verify_in(
        &self,
        txn: &DbTxn,
        targets: &[JoinTarget],
        evidence: &JoinEvidence,
    ) -> crate::Result<JoinCheck> {
        // The same two questions the commit asks (`QueryRunner::commit_confirming`)
        // and an owner observation does: a provider that joins transactions
        // answers in this one, and only one that says it cannot is read at the
        // edge, its answers kept for the commit to confirm.
        let bound = self.acp.bind_transaction(txn.acpstore()?);
        if bound.is_none() && self.acp.supports_transactions() {
            return Err(JoinCollectionError::Unbound.refusal());
        }
        if let Some(bound) = bound {
            for target in targets {
                let observation = bound
                    .observe_registration(
                        &target.policy_id,
                        &target.resource_name,
                        &target.collection_id,
                    )
                    .await
                    .map_err(|error| JoinCollectionError::Provider(error).refusal())?;
                self.decide(target, &observation)
                    .map_err(JoinCollectionError::refusal)?;
            }
            return Ok(JoinCheck::Verified(Vec::new()));
        }
        let (mut answers, mut missing) = (Vec::new(), Vec::new());
        for target in targets {
            let request = self.request(target);
            let Some(answer) = evidence.answer(&request) else {
                missing.push(request);
                continue;
            };
            let observation = query::txn::decode_collection_registration(&answer)
                .map_err(|error| JoinCollectionError::Provider(error).refusal())?;
            self.decide(target, &observation)
                .map_err(JoinCollectionError::refusal)?;
            answers.push((request, answer));
        }
        Ok(if missing.is_empty() {
            JoinCheck::Verified(answers)
        } else {
            JoinCheck::Missing(missing)
        })
    }
}
