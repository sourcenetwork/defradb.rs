//! A provider for policies another deployment owns: the owner's home
//! (`proofs/tla/ForeignPolicy.tla`).
//!
//! It holds a light client of that deployment and nothing else: no worker,
//! no actor and no key. Every answer is a proof verified under the home's
//! ML-DSA-65 committee schedule ([`crate::vera_rs::ForeignHomeTrust`]): its
//! committee of epoch 0,
//! anchored at its genesis identity, which the node is given with the policy
//! and never takes from the home itself, and each later committee, admitted
//! from the home's committee evidence only when the one before it certified
//! it (`proofs/tla/ForeignHomeTrust.tla`). It reads and
//! never writes: what changes the policy's state is made on the owner's
//! home, so every command is refused here.
//!
//! The freshness contract: every answer is made from the newest revision of
//! the home the light client verified, at most its freshness bound old
//! (`FreshnessPolicy::default`, 30 seconds), and a decision is reused while
//! that revision is the newest ([`VeraProvider::decision_state`]). A grant
//! or revocation on the home is seen once a revision holding it is
//! verified, so for up to the bound an answer may be one the home has
//! since changed. A home that cannot be reached answers from its newest
//! verified revision until that revision is older than the bound, and from
//! then on is [`ProviderError::Unavailable`] (`reach`), never a denial; so
//! is a home not yet proven to serve the given genesis. Each new state root
//! of the home is reported to the registry that built the provider, which
//! re-drives what waits on the policies that home owns.
//!
//! Every read is bound to the revision it was answered at: an answer counts
//! only once that revision is proven to descend from the given genesis
//! ([`Lineage`]), is of the term the light client certified last and is no
//! older than the freshness bound. A revision the home proved above the
//! header the light client holds also counts, but is not cached under the
//! older header state.

use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acp_light_client::{
    AcpLightClient, AcpTransport, FollowedSchedule, FreshnessPolicy, SyncState,
};
use alloy_primitives::B256;
use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;
use vera_domain::Mldsa65TransitionTrust;
use vera_modules::acp::types::PolicyRecord;

use super::lineage::{Lineage, Proven, Revision};
use super::{access_request, exact_relationship, format_root, genesis, reach, verified};
use crate::provider::{
    AcpLightClientStatus, ActorRelationshipQuery, ProviderError, ProviderPolicyInfo, SubjectRef,
    VeraProvider,
};
use crate::vera_rs::did_spelling;
use verified::{ProofReadError, VerifiedCallback};

/// Told each time the home's verified state root changes.
pub trait HomeStateListener: MaybeSendSync {
    fn state_changed(&self);
}

/// Reads an object's owner from the home at the state the light client holds,
/// answering the owner and the revision it was read at.
trait OwnerRead<Fut>: Fn(SyncState, String, acp_light_client::Object) -> Fut
where
    Fut: Future<Output = Result<(Option<String>, Revision), ProofReadError>>,
{
}

impl<F, Fut> OwnerRead<Fut> for F
where
    F: Fn(SyncState, String, acp_light_client::Object) -> Fut,
    Fut: Future<Output = Result<(Option<String>, Revision), ProofReadError>>,
{
}

/// Whether the home serves the deployment the node was given: not yet read,
/// the given one, or another.
const UNCHECKED: u8 = 0;
const MATCHES: u8 = 1;
const DIFFERS: u8 = 2;

/// How many times one read is answered again when the revision it was
/// answered at has a different term or root than the light client holds.
const REVISION_ATTEMPTS: usize = 4;

/// Bound proved owners and absences per home.
const OWNER_CACHE_BYTES: usize = 4 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct OwnerKey {
    policy: String,
    resource: String,
    object: String,
    term: u64,
    root: B256,
}

/// A read-only provider of a deployment other than the node's own.
pub struct ForeignProvider {
    light_client: Arc<AcpLightClient>,
    lineage: Arc<Lineage>,
    genesis_id: [u8; 32],
    freshness: FreshnessPolicy,
    owners: inputs::Cache<OwnerKey, Option<String>>,
    owner_cache_hits: AtomicU64,
    owner_cache_misses: AtomicU64,
    served: Arc<AtomicU8>,
    last_invalidation_height: Arc<AtomicU64>,
    _observer: edge::Service,
}

impl ForeignProvider {
    /// A provider of the home whose committee schedule `schedule` starts,
    /// reached through `acp`. Nothing is asked of the home here: one that
    /// is away when it is added is read once it answers. Its light client
    /// and observer run on `edge`, and `listener` hears of every new state
    /// root.
    pub async fn connect(
        acp: Arc<dyn AcpTransport>,
        schedule: Mldsa65TransitionTrust,
        listener: Arc<dyn HomeStateListener>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let genesis_id = schedule.genesis().0 .0;
        let schedule = Arc::new(FollowedSchedule::new(schedule, Arc::clone(&acp)));
        let lineage = Arc::new(Lineage::new(Arc::clone(&acp), genesis_id));
        let freshness = FreshnessPolicy::default();
        let light_client = edge::compat(async move {
            AcpLightClient::with_followed_schedule(
                acp,
                schedule,
                super::ROOT_BOUND_CACHE_STALENESS,
                freshness,
            )
        })
        .await
        .map(Arc::new)
        .map_err(|e| ProviderError::Config(format!("foreign light client: {e}")))?;
        let served = Arc::new(AtomicU8::new(UNCHECKED));
        let last_invalidation_height = Arc::new(AtomicU64::new(0));
        let _observer = edge.spawn_service(edge::compat(observer::observe(
            observer::Observed {
                light_client: light_client.clone(),
                lineage: Arc::clone(&lineage),
                genesis_id,
                served: served.clone(),
                last_invalidation_height: Arc::clone(&last_invalidation_height),
            },
            listener,
        )));
        Ok(Self {
            light_client,
            lineage,
            genesis_id,
            freshness,
            owners: inputs::Cache::new(OWNER_CACHE_BYTES, None),
            owner_cache_hits: AtomicU64::new(0),
            owner_cache_misses: AtomicU64::new(0),
            served,
            last_invalidation_height,
            _observer,
        })
    }

    /// Refuses every read until the home was shown to serve the deployment
    /// the node was given: retryably while that is not yet proven, and for
    /// good once it was shown to serve another. A read is also refused,
    /// retryably and at once, while the newest revision the light client
    /// verified is older than its freshness bound: the home has not been
    /// heard from for that long, and waiting on it inside a query would
    /// spend the query's own deadline (`proofs/tla/ForeignPolicy.tla`
    /// HomeDecision).
    async fn serves_given(&self) -> Result<(), ProviderError> {
        let served = self.served.load(Ordering::Acquire);
        if served == DIFFERS {
            return serving(DIFFERS, self.genesis_id);
        }
        let state = self
            .light_client
            .header_chain()
            .fresh_state()
            .map_err(away)?;
        if served == UNCHECKED {
            match genesis::read(self.light_client.proof_client()).await {
                Ok(id) if id == self.genesis_id => {
                    mark_matching(&self.served);
                }
                Ok(id) => {
                    tracing::warn!(
                        served = %hex::encode(id),
                        given = %hex::encode(self.genesis_id),
                        "a foreign home serves another deployment than the one its policy names"
                    );
                    self.served.store(DIFFERS, Ordering::Release);
                    return serving(DIFFERS, self.genesis_id);
                }
                Err(error) => {
                    return Err(ProviderError::Unavailable(format!(
                        "the foreign home's genesis identity is not yet proven: {error}"
                    )))
                }
            }
        }
        self.descends(Revision::of(&state)).await.map(drop)
    }

    /// Whether an answer at `revision` counts: once `revision` is proven to
    /// descend from the given genesis, is of the term the light client holds
    /// and is fresh. A revision of another history refuses the home for
    /// good; one of another term is overtaken; one not yet proven, or stale,
    /// is retryably unavailable.
    async fn descends(&self, revision: Revision) -> Result<Proven, ProviderError> {
        // The held height is asked when the anchor is recorded, so a read
        // that overlapped a newer one cannot drop the anchor that one kept.
        let held_height = || {
            self.light_client
                .header_chain()
                .fresh_state()
                .ok()
                .map(|state| state.height)
        };
        match self
            .lineage
            .proves_keeping(self.light_client.proof_client(), revision, held_height)
            .await
        {
            Ok(Some(proven)) => {
                let held = self
                    .light_client
                    .header_chain()
                    .fresh_state()
                    .map_err(away)?;
                let superseded =
                    revision.root != held.module_state_root && revision.height <= held.height;
                if proven.term != held.term || superseded {
                    return Err(ProviderError::ProofsOvertaken("foreign revision"));
                }
                fresh(self.freshness, proven)?;
                serving(self.served.load(Ordering::Acquire), self.genesis_id)?;
                Ok(proven)
            }
            Ok(None) => {
                self.served.store(DIFFERS, Ordering::Release);
                Err(ProviderError::Config(format!(
                    "the foreign home changed to a history that does not descend from 0x{}",
                    hex::encode(self.genesis_id)
                )))
            }
            Err(error) => Err(ProviderError::Unavailable(format!(
                "the foreign home did not prove that its revision descends from 0x{}: {error}",
                hex::encode(self.genesis_id)
            ))),
        }
    }

    /// Runs `read` once the home serves the given deployment, and answers
    /// with its value once the revision it was answered at counts
    /// ([`Self::descends`]). A read answered in another term than the one
    /// the light client holds, or at a superseded root, is asked again.
    async fn read<T, F, Fut>(&self, what: &str, read: F) -> Result<T, ProviderError>
    where
        F: VerifiedCallback<(T, Revision), ProofReadError, Fut>,
        Fut: Future<Output = Result<(T, Revision), ProofReadError>>,
    {
        self.read_with_state(what, read)
            .await
            .map(|(value, _, _)| value)
    }

    async fn read_with_state<T, F, Fut>(
        &self,
        what: &str,
        mut read: F,
    ) -> Result<(T, u64, B256), ProviderError>
    where
        F: VerifiedCallback<(T, Revision), ProofReadError, Fut>,
        Fut: Future<Output = Result<(T, Revision), ProofReadError>>,
    {
        // The lineage proofs are round trips to the home as the read is: a
        // caller off the network's threads has no reactor of its own.
        edge::compat(async {
            let mut asked = 1;
            loop {
                let result = match self.serves_given().await {
                    Ok(()) => {
                        let (value, revision) =
                            verified(self.light_client.header_chain(), &mut read)
                                .await
                                .map_err(|error| self.unreached(what, error))?;
                        self.descends(revision)
                            .await
                            .map(|proven| (value, proven.term, revision.root))
                    }
                    Err(error) => Err(error),
                };
                if asked == REVISION_ATTEMPTS
                    || !matches!(result, Err(ProviderError::ProofsOvertaken(_)))
                {
                    return result;
                }
                asked += 1;
            }
        })
        .await
    }

    /// The height a read asks the home's evidence to be at least at.
    fn minimum(&self) -> Result<u64, ProofReadError> {
        Ok(self
            .light_client
            .header_chain()
            .fresh_state()
            .map_err(ProofReadError::report)?
            .height)
    }

    async fn query_object_owner_with<F, Fut>(
        &self,
        policy: &str,
        resource: &str,
        object_id: &str,
        read: F,
    ) -> Result<(bool, String), ProviderError>
    where
        F: OwnerRead<Fut>,
        Fut: Future<Output = Result<(Option<String>, Revision), ProofReadError>>,
    {
        let object = acp_light_client::Object {
            resource: resource.into(),
            id: object_id.into(),
        };
        let key = |term, root| OwnerKey {
            policy: policy.to_owned(),
            resource: resource.to_owned(),
            object: object_id.to_owned(),
            term,
            root,
        };
        let ((owner, from_cache), term, root) = self
            .read_with_state("foreign owner proof", || async {
                let current = self
                    .light_client
                    .header_chain()
                    .fresh_state()
                    .map_err(ProofReadError::report)?;
                if let Some(owner) = self
                    .owners
                    .get(&key(current.term, current.module_state_root), 0)
                {
                    self.owner_cache_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(((owner, true), Revision::of(&current)));
                }
                self.owner_cache_misses.fetch_add(1, Ordering::Relaxed);
                let (owner, revision) = read(current, policy.to_owned(), object.clone()).await?;
                let owner = owner.map(|owner| did_spelling::defra(owner.as_str()).into_owned());
                Ok(((owner, false), revision))
            })
            .await?;
        let cacheable = self
            .light_client
            .header_chain()
            .fresh_state()
            .is_ok_and(|state| state.term == term && state.module_state_root == root);
        if !from_cache && cacheable {
            let bytes = 2 * (policy.len() + resource.len() + object_id.len())
                + owner.as_ref().map_or(0, String::len);
            self.owners.insert(
                key(term, root),
                owner.clone(),
                bytes,
                0,
                self.owners.generation(),
            );
        }
        Ok(match owner {
            Some(owner) => (true, owner),
            None => (false, String::new()),
        })
    }

    /// The error of an observation read as `what`: a query error the home
    /// gave while the light client holds no fresh state did not reach it.
    fn unreached(&self, what: &str, error: ProofReadError) -> ProviderError {
        match error {
            ProofReadError::Provider(error) => match error {
                ProviderError::Query(message)
                    if self.light_client.header_chain().fresh_state().is_err() =>
                {
                    ProviderError::Unavailable(format!("{what}: {message}"))
                }
                error => error,
            },
            error => reach::read_error(&self.light_client, what, error),
        }
    }

    fn policy_key(policy_id: &str) -> Result<String, ProviderError> {
        vera_client::parse_policy_id(policy_id)
            .map(hex::encode)
            .map_err(|e| ProviderError::Query(e.to_string()))
    }
}

/// A cache key binds the verified term and root together.
fn cache_state(term: u64, root: B256) -> String {
    format!("{term}:{root:#x}")
}

/// Whether an answer at `term` and `root` may be cached under the state a
/// caller requested. A newer proven answer is returned, but never stored
/// under the older key.
fn requested_state(state: Option<&str>, term: u64, root: B256) -> bool {
    state.is_some_and(|state| state == cache_state(term, root))
}

/// A matching genesis cannot clear a refusal that another task published.
fn mark_matching(served: &AtomicU8) {
    let _ = served.compare_exchange(UNCHECKED, MATCHES, Ordering::AcqRel, Ordering::Acquire);
}

/// Whether a home whose genesis check stands at `served` may be read: only
/// once it was proven to serve `genesis_id`. Until then nothing it says is
/// known to be that deployment's, so a read is retryably unavailable.
fn serving(served: u8, genesis_id: [u8; 32]) -> Result<(), ProviderError> {
    match served {
        MATCHES => Ok(()),
        DIFFERS => Err(ProviderError::Config(format!(
            "the foreign home does not serve the deployment whose genesis is 0x{}",
            hex::encode(genesis_id)
        ))),
        _ => Err(ProviderError::Unavailable(format!(
            "the foreign home is not yet proven to serve the deployment whose genesis is 0x{}",
            hex::encode(genesis_id)
        ))),
    }
}

fn away(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("the foreign home is away: {error}"))
}

/// Refuses a proven revision whose block time lies outside `freshness`: one
/// older than its age bound, or ahead of the local clock by more than its
/// skew.
fn fresh(freshness: FreshnessPolicy, proven: Proven) -> Result<(), ProviderError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let time = Duration::from_secs(proven.timestamp);
    if time > now.saturating_add(freshness.max_future_skew) {
        return Err(ProviderError::Unavailable(
            "the foreign home's revision lies ahead of the local clock".into(),
        ));
    }
    if now.saturating_sub(time) >= freshness.max_age {
        return Err(ProviderError::Unavailable(
            "the foreign home's revision is older than its freshness bound".into(),
        ));
    }
    Ok(())
}

/// A command refused: what changes a foreign policy's state is made on the
/// home that owns it.
fn owned_elsewhere(what: &str) -> ProviderError {
    ProviderError::Unsupported(format!(
        "{what} under a policy another deployment owns is made on that deployment's home"
    ))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl VeraProvider for ForeignProvider {
    /// No worker of this node submits to the home.
    fn authorized_account(&self) -> String {
        String::new()
    }

    /// A delete archives nothing on the home: the owner's home does.
    fn archive_object_on_document_delete(&self) -> bool {
        false
    }

    async fn create_bearer_token(&self, _did: &str) -> Result<String, ProviderError> {
        Err(owned_elsewhere("a bearer token"))
    }

    fn self_did(&self) -> Option<String> {
        None
    }

    fn canonical_actor(&self, did: &str) -> String {
        did_spelling::defra(did).into_owned()
    }

    async fn create_policy(
        &self,
        _policy_yaml: &str,
        _nonce: Option<acp::PolicyNonce>,
    ) -> Result<String, ProviderError> {
        Err(owned_elsewhere("a policy"))
    }

    async fn register_object(
        &self,
        _bearer_token: &str,
        _policy_id: &str,
        _resource: &str,
        _object_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> Result<(), ProviderError> {
        Err(owned_elsewhere("a registration"))
    }

    async fn archive_object(
        &self,
        _bearer_token: &str,
        _policy_id: &str,
        _resource: &str,
        _object_id: &str,
    ) -> Result<(), ProviderError> {
        Err(owned_elsewhere("an archive"))
    }

    async fn set_relationship(
        &self,
        _bearer_token: &str,
        _policy_id: &str,
        _resource: &str,
        _object_id: &str,
        _relation: &str,
        _subject: &SubjectRef,
    ) -> Result<bool, ProviderError> {
        Err(owned_elsewhere("a relationship"))
    }

    async fn delete_relationship(
        &self,
        _bearer_token: &str,
        _policy_id: &str,
        _resource: &str,
        _object_id: &str,
        _relation: &str,
        _subject: &SubjectRef,
    ) -> Result<bool, ProviderError> {
        Err(owned_elsewhere("a relationship"))
    }

    async fn query_policy(
        &self,
        policy_id: &str,
    ) -> Result<Option<ProviderPolicyInfo>, ProviderError> {
        let id = Self::policy_key(policy_id)?;
        let proof = self
            .read("foreign policy proof", || async {
                let record = self
                    .light_client
                    .read_policy(&id)
                    .await
                    .map_err(ProofReadError::report)?;
                let fresh = self
                    .light_client
                    .header_chain()
                    .fresh_state()
                    .map_err(ProofReadError::report)?;
                let height = if record.module_state_root == fresh.module_state_root {
                    record.verified_at_height.max(fresh.height)
                } else {
                    record.verified_at_height
                };
                let revision = Revision {
                    height,
                    root: record.module_state_root,
                };
                Ok((record, revision))
            })
            .await?;
        let Some(bytes) = proof.value.as_deref() else {
            return Ok(None);
        };
        let record: PolicyRecord = serde_json::from_slice(bytes)
            .map_err(|e| ProviderError::Query(format!("policy JSON: {e}")))?;
        if record.policy.id.as_str() != id {
            return Err(ProviderError::Query(
                "policy record identity mismatch".into(),
            ));
        }
        Ok(Some(ProviderPolicyInfo {
            id,
            name: record.policy.name,
            raw_policy: Some(record.raw_policy),
        }))
    }

    async fn query_object_owner(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<(bool, String), ProviderError> {
        let policy = Self::policy_key(policy_id)?;
        self.query_object_owner_with(
            &policy,
            resource,
            object_id,
            |current, policy, object| async move {
                let (revision, owner) = self
                    .light_client
                    .proof_client()
                    .read_current_object_owner(&policy, &object, current.height)
                    .await
                    .map_err(ProofReadError::report)?;
                Ok((
                    owner.map(|owner| did_spelling::defra(owner.0.as_str()).into_owned()),
                    Revision::of(&revision),
                ))
            },
        )
        .await
    }

    async fn query_actor_relationship(
        &self,
        query: ActorRelationshipQuery<'_>,
    ) -> Result<bool, ProviderError> {
        self.read("foreign relationship", || async {
            exact_relationship::query_at(&self.light_client, query).await
        })
        .await
    }

    async fn verify_transport_sentinel(
        &self,
        query: &acp::TransportSentinelQuery,
    ) -> Result<bool, ProviderError> {
        self.read("foreign sentinel", || async {
            exact_relationship::sentinel_at(&self.light_client, query).await
        })
        .await
    }

    async fn verify_access(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        permission: &str,
        actor_did: &str,
    ) -> Result<bool, ProviderError> {
        self.verify_access_for_cache(policy_id, resource, object_id, permission, actor_did, None)
            .await
            .map(|(allowed, _)| allowed)
    }

    async fn verify_access_for_cache(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        permission: &str,
        actor_did: &str,
        state: Option<&str>,
    ) -> crate::Result<(bool, bool)> {
        let policy_id = Self::policy_key(policy_id)?;
        let request = access_request(resource, object_id, permission, actor_did)?;
        let (allowed, term, root) = self
            .read_with_state("foreign verified permission", || async {
                let (revision, allowed) = self
                    .light_client
                    .proof_client()
                    .verify_current_permission(&policy_id, &request, self.minimum()?)
                    .await
                    .map_err(ProofReadError::report)?;
                Ok((allowed, Revision::of(&revision)))
            })
            .await?;
        Ok((allowed, requested_state(state, term, root)))
    }

    /// Every decision is a permission proof of the home verified at a
    /// revision no older than the light client's freshness limit.
    fn proves_decisions(&self) -> bool {
        true
    }

    /// The home's verified state while it is fresh: a decision is remembered
    /// under it, and under nothing once the home has gone quiet for longer
    /// than the freshness limit.
    fn decision_state(&self) -> Option<String> {
        if self.served.load(Ordering::Acquire) != MATCHES {
            return None;
        }
        self.light_client
            .header_chain()
            .fresh_state()
            .ok()
            .map(|state| cache_state(state.term, state.module_state_root))
    }

    fn acp_light_client_status(&self) -> Result<AcpLightClientStatus, ProviderError> {
        let sync = self.light_client.header_chain().state();
        Ok(AcpLightClientStatus {
            height: sync.as_ref().map_or(0, |state| state.height),
            chain_time: sync.as_ref().map(|state| state.timestamp),
            module_state_root: sync
                .as_ref()
                .map_or_else(String::new, |state| format_root(state.module_state_root)),
            cache_entries: self.light_client.cache().len(),
            owner_cache_entries: self.owners.len(),
            owner_cache_bytes: self.owners.bytes(),
            owner_cache_hits: self.owner_cache_hits.load(Ordering::Relaxed),
            owner_cache_misses: self.owner_cache_misses.load(Ordering::Relaxed),
            last_invalidation_height: self.last_invalidation_height.load(Ordering::Relaxed),
            connected: sync.is_some(),
            owed_replays: 0,
        })
    }
}

#[path = "foreign_observer.rs"]
mod observer;

#[cfg(test)]
#[path = "foreign_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "foreign_home_tests.rs"]
mod home_tests;
