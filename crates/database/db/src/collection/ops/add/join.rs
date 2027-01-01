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

use std::sync::Arc;

use acp::DocumentACP;
use defra_core::RequestContext;
use identity::Did;
use query::prepared::PreparedInputRequest;
use query::txn::{CollectionEvidenceKey, OwnerAnswer, JOIN_EXISTING};
use rapidhash::RapidHashMap;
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
/// each was read for, and whether it was read again unchanged.
#[derive(Clone, Default)]
pub(crate) struct JoinEvidence {
    answers: RapidHashMap<PreparedInputRequest, (Arc<[u8]>, bool)>,
}

impl JoinEvidence {
    fn answer(&self, request: &PreparedInputRequest) -> Option<Arc<[u8]>> {
        self.answers.get(request).map(|(answer, _)| answer.clone())
    }

    /// The requests among `answers` not yet read again unchanged.
    pub(crate) fn unconfirmed(&self, answers: &[OwnerAnswer]) -> Vec<PreparedInputRequest> {
        answers
            .iter()
            .filter(|(request, _)| {
                !self
                    .answers
                    .get(request)
                    .is_some_and(|(_, confirmed)| *confirmed)
            })
            .map(|(request, _)| request.clone())
            .collect()
    }

    /// Ask the provider for `requests`, at the edge. An answer that is the
    /// one already held is confirmed; any other replaces it, unconfirmed.
    pub(crate) async fn observe(
        &mut self,
        join: &Join,
        requests: Vec<PreparedInputRequest>,
    ) -> crate::Result<()> {
        for request in requests {
            let answer = query::txn::observe_collection_registration(&join.acp, &request)
                .await
                .map_err(|error| JoinCollectionError::Provider(error).refusal())?;
            let confirmed = self.answer(&request).is_some_and(|held| held == answer);
            self.answers.insert(request, (answer, confirmed));
        }
        Ok(())
    }
}

impl Join {
    /// The join `context` asks for, when it asks for one: its owner must be
    /// one DID, the node must run document access control, and somebody must
    /// ask.
    pub(crate) fn of(
        context: &RequestContext,
        acp: Option<&Arc<dyn DocumentACP>>,
        caller: Option<&Did>,
    ) -> Result<Option<Self>, JoinCollectionError> {
        let Some(owner) = context.join_expected_owner() else {
            return Ok(None);
        };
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
        let acp = acp.ok_or(JoinCollectionError::NoDocumentAcp)?;
        let caller = caller
            .filter(|caller| !caller.is_wildcard())
            .ok_or(JoinCollectionError::NoIdentity)?;
        Ok(Some(Self {
            acp: acp::bound_to_request(acp, context),
            caller: caller.clone(),
            expected_owner,
            bearer: context.bearer_token_for(caller.as_str()),
        }))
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
        if let Some(bound) = self.acp.bind_transaction(txn.acpstore()?) {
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
