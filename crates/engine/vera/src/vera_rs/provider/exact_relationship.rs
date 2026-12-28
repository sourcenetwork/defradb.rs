use std::sync::Arc;

use acp_light_client::{AcpLightClient, Actor, ModuleId, Object, SyncState, VerifiedRecord};
use alloy_primitives::B256;
use commonware_codec::Decode as _;
use futures::future::{join, join_all};
use vera_domain::{Block, BlockCfg, LightBlock, TxCfg, MAX_BLOCK_TXS, MAX_TX_BYTES};
use vera_modules::acp::{
    keys, object_state,
    relation_generations::RelationPair,
    relationship_values,
    types::{PolicyRecord, Relationship, RelationshipRecord, Subject},
};
use vera_permission::RecordResponse;

use super::lineage::Revision;
use super::verified::{ProofReadError as Failure, RootCacheSync};
use crate::provider::{ActorRelationshipQuery, ProviderError};

pub(super) async fn query(
    client: &Arc<AcpLightClient>,
    query: ActorRelationshipQuery<'_>,
) -> Result<bool, Failure> {
    Box::pin(query_at(client, query))
        .await
        .map(|(present, _)| present)
}

/// [`query`], with the revision every proof of the answer was taken at.
pub(super) async fn query_at(
    client: &Arc<AcpLightClient>,
    query: ActorRelationshipQuery<'_>,
) -> Result<(bool, Revision), Failure> {
    let subject = entity_subject(query.actor)?;
    let policy_id = hex::encode(super::VeraRsProvider::policy_id_to_bytes32(query.policy)?);
    let target = prepare_target(&policy_id, query, subject, false);
    let fresh = client
        .header_chain()
        .fresh_state()
        .map_err(Failure::report)?;

    // Wave 1: fetch the policy, owner, and object-incarnation proofs in
    // parallel so all three land in a single network RTT.
    let (policy_res, fetched) = join(
        fetch_policy(client, &policy_id),
        fetch_owner_and_object(client, &policy_id, &target, fresh.height),
    )
    .await;
    let (policy_root, policy_height, record) = parse_policy(
        &policy_id,
        policy_res?,
        fresh.height,
        fresh.module_state_root,
    )?;
    let resolved = resolve_target(
        client,
        &policy_id,
        &record,
        policy_root,
        policy_height,
        fresh.height,
        target,
        fetched,
    )
    .await?;

    // Wave 2: fetch the exact generation- and incarnation-qualified
    // relationship proof and verify it shares `policy_root` (`INV_SameRoot`).
    let proof = fetch_relationship(client, &policy_id, &resolved).await?;
    let present = verify_relationship(
        client.as_ref(),
        &policy_id,
        policy_root,
        policy_height,
        &resolved,
        proof,
    )?;
    Ok((
        present,
        Revision {
            height: policy_height,
            root: policy_root,
        },
    ))
}

pub(super) async fn sentinel(
    client: &Arc<AcpLightClient>,
    selection: &acp::TransportSentinelQuery,
) -> Result<bool, Failure> {
    sentinel_at(client, selection)
        .await
        .map(|(present, _)| present)
}

/// [`sentinel`], with the revision every proof of the answer was taken at.
pub(super) async fn sentinel_at(
    client: &Arc<AcpLightClient>,
    selection: &acp::TransportSentinelQuery,
) -> Result<(bool, Revision), Failure> {
    let acp::TransportSentinelQuery {
        policy,
        resource,
        child,
        parent,
        device_node,
        group,
        account,
        device,
    } = selection;
    for actor in [account, device] {
        let did =
            identity::Did::new(actor).map_err(|error| ProviderError::Query(error.to_string()))?;
        if did.is_wildcard() {
            return Err(ProviderError::Query("explicit actor required".into()).into());
        }
    }
    if [policy, resource, child, parent, device_node, group]
        .iter()
        .any(|value| value.is_empty())
    {
        return Err(ProviderError::Query("sentinel selector is incomplete".into()).into());
    }
    let policy_id = hex::encode(super::VeraRsProvider::policy_id_to_bytes32(policy)?);
    let make_query = |resource, object, relation, actor| ActorRelationshipQuery {
        requester: account,
        policy,
        resource,
        object,
        relation,
        actor,
    };
    let targets = [
        prepare_target(
            &policy_id,
            make_query(resource, child, "parent", account),
            relationship_values::object_subject("nodes", parent),
            true,
        ),
        prepare_target(
            &policy_id,
            make_query("nodes", parent, "owner", account),
            entity_subject(account)?,
            true,
        ),
        prepare_target(
            &policy_id,
            make_query("nodes", device_node, "transport_publisher", device),
            entity_subject(device)?,
            true,
        ),
        prepare_target(
            &policy_id,
            make_query("device_groups", group, "member", device),
            entity_subject(device)?,
            true,
        ),
    ];
    let fresh = client
        .header_chain()
        .fresh_state()
        .map_err(Failure::report)?;

    // Wave 1: fetch the policy ONCE concurrently with all 4 (owner, object)
    // proof pairs (1 network RTT instead of 12 serial RPCs).
    let (policy_res, fetched) = join(
        fetch_policy(client, &policy_id),
        join_all(
            targets
                .iter()
                .map(|target| fetch_owner_and_object(client, &policy_id, target, fresh.height)),
        ),
    )
    .await;
    let (policy_root, policy_height, record) = parse_policy(
        &policy_id,
        policy_res?,
        fresh.height,
        fresh.module_state_root,
    )?;

    let mut resolved = Vec::with_capacity(targets.len());
    for (target, pair) in targets.into_iter().zip(fetched) {
        resolved.push(
            resolve_target(
                client,
                &policy_id,
                &record,
                policy_root,
                policy_height,
                fresh.height,
                target,
                pair,
            )
            .await?,
        );
    }

    // Wave 2: fetch all 4 exact relationship proofs concurrently (1 network
    // RTT) and verify every proof shares `policy_root` (`INV_SameRoot`).
    let proofs = join_all(
        resolved
            .iter()
            .map(|target| fetch_relationship(client, &policy_id, target)),
    )
    .await;

    let mut all_present = true;
    for (target, proof_res) in resolved.iter().zip(proofs) {
        let present = verify_relationship(
            client.as_ref(),
            &policy_id,
            policy_root,
            policy_height,
            target,
            proof_res?,
        )?;
        all_present &= present;
    }
    Ok((
        all_present,
        Revision {
            height: policy_height,
            root: policy_root,
        },
    ))
}

struct PreparedTarget<'a> {
    query: ActorRelationshipQuery<'a>,
    subject: Subject,
    require_owner: bool,
    object_id: String,
    owner_object: Object,
    object_key: Result<Vec<u8>, ProviderError>,
}

struct FetchedTarget {
    owner: Result<(SyncState, Option<Actor>), Failure>,
    object: Option<Result<RecordResponse, Failure>>,
}

struct ResolvedTarget<'a> {
    relationship: Relationship,
    incarnation: u64,
    generations: RelationPair,
    storage_key: String,
    require_owner: bool,
    relation: &'a str,
    requester: &'a str,
}

fn prepare_target<'a>(
    policy_id: &str,
    query: ActorRelationshipQuery<'a>,
    subject: Subject,
    require_owner: bool,
) -> PreparedTarget<'a> {
    let object_id = if query.resource == ACTOR_RESOURCE {
        vera_modules::actor::canonical_str(query.object).into_owned()
    } else {
        query.object.to_owned()
    };
    let owner_object = Object {
        resource: query.resource.into(),
        id: object_id.clone(),
    };
    let object_key = object_state::validate_key(policy_id, query.resource, &object_id)
        .map(|()| object_state::key(policy_id, query.resource, &object_id))
        .map_err(|e| ProviderError::Query(e.to_string()));
    PreparedTarget {
        query,
        subject,
        require_owner,
        object_id,
        owner_object,
        object_key,
    }
}

async fn fetch_policy(client: &AcpLightClient, policy_id: &str) -> Result<VerifiedRecord, Failure> {
    client
        .read_policy(policy_id)
        .await
        .map_err(|e| light_client_err(client, "policy", e))
}

async fn fetch_owner_and_object(
    client: &AcpLightClient,
    policy_id: &str,
    target: &PreparedTarget<'_>,
    minimum: u64,
) -> FetchedTarget {
    let owner_fut = async {
        client
            .proof_client()
            .read_current_object_owner(policy_id, &target.owner_object, minimum)
            .await
            .map_err(Failure::report)
    };
    let object_fut = async {
        match &target.object_key {
            Ok(key) => Some(
                client
                    .proof_client()
                    .fetch_and_verify_record(ModuleId::Acp, key, minimum)
                    .await
                    .map_err(Failure::report),
            ),
            Err(_) => None,
        }
    };
    let (owner, object) = join(owner_fut, object_fut).await;
    FetchedTarget { owner, object }
}

fn parse_policy(
    policy_id: &str,
    policy: VerifiedRecord,
    fresh_height: u64,
    fresh_root: B256,
) -> Result<(B256, u64, PolicyRecord), ProviderError> {
    let fail = |error: String| ProviderError::Query(error);
    let record: PolicyRecord = serde_json::from_slice(
        policy
            .value
            .as_deref()
            .ok_or_else(|| fail("policy is unavailable".into()))?,
    )
    .map_err(|e| fail(e.to_string()))?;
    if record.policy.id.as_str() != policy_id {
        return Err(fail("policy identity does not match its proof".into()));
    }
    record
        .relations
        .validate(&record.policy)
        .map_err(|e| fail(e.to_string()))?;
    let policy_height = if fresh_root == policy.module_state_root {
        policy.verified_at_height.max(fresh_height)
    } else {
        policy.verified_at_height
    };
    Ok((policy.module_state_root, policy_height, record))
}

#[allow(clippy::too_many_arguments)]
async fn resolve_target<'a>(
    client: &AcpLightClient,
    policy_id: &str,
    record: &PolicyRecord,
    policy_root: B256,
    policy_height: u64,
    minimum: u64,
    target: PreparedTarget<'a>,
    fetched: FetchedTarget,
) -> Result<ResolvedTarget<'a>, Failure> {
    let fail = |error: String| ProviderError::Query(error);
    let (owner_revision, owner) = fetched.owner?;
    at_policy_root_synced(
        client,
        policy_root,
        policy_height,
        owner_revision.module_state_root,
        owner_revision.height,
        Some(owner_revision.term),
        "ownership",
    )?;
    let is_owner = owner_authorizes(
        owner.as_ref().map(|owner| owner.0.as_str()),
        target.query.requester,
    )?;
    if !is_owner {
        if target.require_owner {
            return Err(ProviderError::RelationshipObservationDenied.into());
        }
        let manager_names = managers(record, target.query.resource, target.query.relation);
        let requests = manager_names
            .into_iter()
            .map(|manager| {
                super::access_request(
                    target.query.resource,
                    &target.object_id,
                    manager,
                    target.query.requester,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let results = join_all(requests.iter().map(|request| async {
            client
                .proof_client()
                .verify_current_permission(policy_id, request, minimum)
                .await
                .map_err(Failure::report)
        }))
        .await;
        let mut authorized = false;
        let mut first_error = None;
        for result in results {
            match result {
                Ok((revision, allowed)) => {
                    match at_policy_root_synced(
                        client,
                        policy_root,
                        policy_height,
                        revision.module_state_root,
                        revision.height,
                        Some(revision.term),
                        "authorization",
                    ) {
                        Ok(()) if allowed => {
                            authorized = true;
                            break;
                        }
                        Ok(()) => {}
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error.into());
                            }
                        }
                    }
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if !authorized {
            if let Some(error) = first_error {
                return Err(error);
            }
            return Err(ProviderError::RelationshipObservationDenied.into());
        }
    }
    target.object_key?;
    let object = fetched
        .object
        .expect("object fetched when object_key validated")?;
    let object_root = object
        .revision
        .module_state_root
        .parse::<B256>()
        .map_err(|e| fail(e.to_string()))?;
    let object_term = if object_root == policy_root {
        None
    } else {
        Some(light_block_term(&object.revision)?)
    };
    at_policy_root_synced(
        client,
        policy_root,
        policy_height,
        object_root,
        object.revision.height,
        object_term,
        "object",
    )?;
    let current_incarnation = object
        .record
        .value
        .as_deref()
        .map(|bytes| object_state::decode(bytes.as_ref()))
        .transpose()
        .map_err(|e| fail(e.to_string()))?
        .unwrap_or(0);
    let incarnation = if target.query.relation == "owner" {
        0
    } else {
        current_incarnation
    };
    let relationship = relationship_values::relationship(
        target.query.resource,
        target.object_id.as_str(),
        target.query.relation,
        target.subject,
    );
    let generations = record
        .relations
        .pair(&relationship)
        .map_err(|e| fail(e.to_string()))?;
    let storage_key = keys::relationship_storage_key(&relationship, incarnation);
    Ok(ResolvedTarget {
        relationship,
        incarnation,
        generations,
        storage_key,
        require_owner: target.require_owner,
        relation: target.query.relation,
        requester: target.query.requester,
    })
}

async fn fetch_relationship(
    client: &AcpLightClient,
    policy_id: &str,
    target: &ResolvedTarget<'_>,
) -> Result<VerifiedRecord, Failure> {
    client
        .read_relationship(policy_id, target.generations, &target.storage_key)
        .await
        .map_err(|e| light_client_err(client, "relationship", e))
}

fn verify_relationship<S>(
    sync: &S,
    policy_id: &str,
    policy_root: B256,
    policy_height: u64,
    target: &ResolvedTarget<'_>,
    proof: VerifiedRecord,
) -> Result<bool, ProviderError>
where
    S: RootCacheSync,
{
    at_policy_root_synced(
        sync,
        policy_root,
        policy_height,
        proof.module_state_root,
        proof.verified_at_height,
        None,
        "relationship",
    )?;
    let present = granted(
        proof.value.as_deref(),
        policy_id,
        &target.relationship,
        target.incarnation,
        target.generations,
    )?;
    if present && target.require_owner && target.relation != "owner" {
        let found: RelationshipRecord =
            serde_json::from_slice(proof.value.as_deref().expect("present record"))
                .map_err(|error| ProviderError::Query(error.to_string()))?;
        if !issued_by(&found.metadata.owner_did, target.requester) {
            return Ok(false);
        }
    }
    Ok(present)
}

fn light_block_term(light: &LightBlock) -> Result<u64, ProviderError> {
    let encoded = light.block.strip_prefix("0x").unwrap_or(&light.block);
    let bytes = hex::decode(encoded).map_err(|e| ProviderError::Query(e.to_string()))?;
    let block = Block::decode_cfg(
        commonware_codec::Copying(bytes.as_slice()),
        &BlockCfg {
            max_txs: MAX_BLOCK_TXS,
            tx: TxCfg {
                max_tx_bytes: MAX_TX_BYTES,
            },
        },
    )
    .map_err(|e| ProviderError::Query(e.to_string()))?;
    Ok(block.term)
}

fn light_client_err<S, E>(sync: &S, what: &'static str, error: E) -> Failure
where
    S: RootCacheSync,
    E: AsRef<dyn std::error::Error + Send + Sync + 'static>
        + std::fmt::Display
        + std::fmt::Debug
        + Send
        + Sync
        + 'static,
{
    if super::verified::is_light_client_overtaken(&error) {
        if let Some(head) = sync.head() {
            sync.invalidate_stale(head.module_state_root);
        }
        ProviderError::ProofsOvertaken(what).into()
    } else {
        Failure::report(error)
    }
}

fn entity_subject(actor: &str) -> Result<Subject, ProviderError> {
    serde_json::from_value(serde_json::json!({"actor": vera_modules::actor::canonical_str(actor)}))
        .map_err(|error| ProviderError::Query(error.to_string()))
}

fn issued_by(issuer: &str, account: &str) -> bool {
    vera_modules::actor::canonical_str(issuer) == vera_modules::actor::canonical_str(account)
}

/// The resource whose objects are actors in every acp policy.
const ACTOR_RESOURCE: &str = "actor";

/// The relations of `resource` whose holders manage `relation`.
fn managers<'a>(record: &'a PolicyRecord, resource: &str, relation: &str) -> Vec<&'a str> {
    record
        .policy
        .resources
        .iter()
        .filter(|candidate| candidate.name.as_str() == resource)
        .flat_map(|candidate| &candidate.relations)
        .filter(|candidate| {
            candidate
                .manages
                .iter()
                .any(|managed| managed.as_str() == relation)
        })
        .map(|candidate| candidate.name.as_str())
        .collect()
}

/// Whether the proven owner is the requester. A proven absence of an owner
/// refuses the requester as an owner that is not the requester and a relation
/// nobody can hold would: an unregistered document is not told apart from a
/// registered one the requester may not manage.
fn owner_authorizes(owner: Option<&str>, requester: &str) -> Result<bool, ProviderError> {
    let Some(owner) = owner else {
        return Err(ProviderError::RelationshipObservationDenied);
    };
    Ok(vera_modules::actor::canonical_str(owner) == vera_modules::actor::canonical_str(requester))
}

/// Every proof of one observation must be taken at the policy's certified
/// root; proofs of different roots are an overtaken observation, which the
/// provider asks again
/// (`proofs/tla/ExactRelationshipObservation.tla`, `INV_SameRoot`).
///
/// When a direct `proof_client` read returns a certified root newer than the
/// light client's cached policy proof, immediately evict stale cache entries
/// (without blocking on `wait_for_height`) so the next retry fetches a live
/// policy proof concurrently with the other proofs and advances `HeaderChain`
/// via `accept_response`.
fn at_policy_root_synced<S>(
    sync: &S,
    policy: B256,
    policy_height: u64,
    found: B256,
    found_height: u64,
    found_term: Option<u64>,
    what: &'static str,
) -> Result<(), ProviderError>
where
    S: RootCacheSync,
{
    if found == policy {
        return Ok(());
    }
    super::verified::reconcile_overtaken_root(sync, policy_height, found, found_height, found_term);
    Err(ProviderError::ProofsOvertaken(what))
}

/// What a verified relationship record says about the requested grant: an
/// absent record is a proven absence, an archived one a revoked grant, and a
/// record of any other grant is an error, never an absence.
fn granted(
    value: Option<&[u8]>,
    policy_id: &str,
    relationship: &Relationship,
    incarnation: u64,
    generations: RelationPair,
) -> Result<bool, ProviderError> {
    let Some(value) = value else {
        return Ok(false);
    };
    let found: RelationshipRecord =
        serde_json::from_slice(value).map_err(|e| ProviderError::Query(e.to_string()))?;
    if found.policy_id != policy_id
        || &found.relationship != relationship
        || found.incarnation != incarnation
        || found.generations != generations
    {
        return Err(ProviderError::Query(
            "relationship proof names a different grant".into(),
        ));
    }
    Ok(!found.archived)
}

#[cfg(test)]
mod tests {
    use super::super::verified::ObservedHead;
    use super::*;
    use acp_light_client::TransportError;

    struct MockLightClient {
        head: std::cell::Cell<Option<ObservedHead>>,
        certified_term: std::cell::Cell<u64>,
        cache: acp_light_client::AcpCache,
    }

    impl MockLightClient {
        fn new(head: ObservedHead) -> Self {
            Self {
                head: std::cell::Cell::new(Some(head)),
                certified_term: std::cell::Cell::new(head.term),
                cache: acp_light_client::AcpCache::new(10),
            }
        }

        /// Mirrors `AcpLightClient::read_policy`: serves the cached policy root
        /// while the header chain still holds that root, and on a cache miss
        /// fetches `live` and advances the header chain via `accept_response`.
        fn read_policy(&self, key: &str, live: (u64, B256)) -> (u64, B256) {
            let head = self.head.get().expect("synced head");
            if let Some(cached) = self.cache.get(key, head.height, head.module_state_root) {
                return (cached.verified_at_height, cached.module_state_root);
            }
            self.head.set(Some(ObservedHead {
                height: live.0,
                term: head.term,
                module_state_root: live.1,
            }));
            self.cache
                .insert(key, Some(Arc::from(&b"policy"[..])), live.0, live.1);
            live
        }
    }

    impl RootCacheSync for MockLightClient {
        fn head(&self) -> Option<ObservedHead> {
            self.head.get()
        }

        fn certified_term(&self) -> u64 {
            self.certified_term.get()
        }

        fn invalidate_stale(&self, current_root: B256) {
            self.cache.invalidate_stale(current_root);
        }
    }

    #[test]
    fn a_previous_owners_grant_is_not_issued_by_the_new_owner() {
        assert!(issued_by("did:key:first", "did:key:first"));
        assert!(!issued_by("did:key:first", "did:key:second"));
    }

    fn relationship() -> Relationship {
        serde_json::from_value(serde_json::json!({
            "object": { "resource": "users", "id": "doc" },
            "relation": "reader",
            "subject": { "actor": "did:key:z6Mkreader" },
        }))
        .unwrap()
    }

    #[test]
    fn a_proof_at_another_root_answers_nothing() {
        let policy = B256::repeat_byte(1);
        let client = MockLightClient::new(ObservedHead {
            height: 10,
            term: 0,
            module_state_root: policy,
        });
        assert!(at_policy_root_synced(&client, policy, 10, policy, 10, Some(0), "object").is_ok());
        for what in ["ownership", "authorization", "object", "relationship"] {
            let refused =
                at_policy_root_synced(&client, policy, 10, B256::repeat_byte(2), 11, Some(0), what);
            assert!(
                matches!(&refused, Err(ProviderError::ProofsOvertaken(named)) if *named == what),
                "{refused:?}"
            );
        }
    }

    /// An observation whose later proof came back at a newer root, `overtaken`
    /// times, and then at the policy's: asked again through `verified`.
    async fn asked_through_verified(overtaken: usize) -> (Result<bool, Failure>, usize) {
        let asked = std::cell::Cell::new(0);
        let heads = super::super::transport_tests::silent_heads().await;
        let policy = B256::repeat_byte(1);
        let client = MockLightClient::new(ObservedHead {
            height: 10,
            term: 0,
            module_state_root: policy,
        });
        let outcome = super::super::verified::verified(&heads, || {
            asked.set(asked.get() + 1);
            let ask = asked.get();
            let client = &client;
            async move {
                let (found, height) = if ask <= overtaken {
                    (B256::repeat_byte(2), 11)
                } else {
                    (policy, 10)
                };
                at_policy_root_synced(client, policy, 10, found, height, Some(0), "relationship")
                    .map(|()| true)
                    .map_err(Failure::from)
            }
        })
        .await;
        (outcome, asked.get())
    }

    #[nuclei::test]
    async fn an_overtaken_observation_is_asked_again_at_one_root() {
        let (outcome, asked) = asked_through_verified(1).await;
        assert!(outcome.unwrap());
        assert_eq!(asked, 2);
    }

    #[nuclei::test]
    async fn an_observation_overtaken_at_every_ask_ends_in_the_refusal() {
        let (outcome, asked) = asked_through_verified(usize::MAX).await;
        let error = outcome.unwrap_err();
        assert!(matches!(
            error,
            Failure::Provider(ProviderError::ProofsOvertaken("relationship"))
        ));
        assert_eq!(
            asked,
            super::super::verified::ATTEMPTS,
            "the retry budget a verified read has"
        );
    }

    #[test]
    fn an_absent_owner_refuses_as_a_registered_document_does() {
        assert!(matches!(
            owner_authorizes(None, "did:key:z6Mkreader"),
            Err(ProviderError::RelationshipObservationDenied)
        ));
        assert!(!owner_authorizes(Some("did:key:z6Mkowner"), "did:key:z6Mkreader").unwrap());
        assert!(owner_authorizes(Some("did:key:z6Mkowner"), "did:key:z6Mkowner").unwrap());
    }

    #[test]
    fn only_a_verified_record_of_the_grant_answers() {
        let pair = RelationPair {
            target: 1,
            subject: 0,
        };
        assert!(!granted(None, "policy", &relationship(), 0, pair).unwrap());
        assert!(granted(Some(b"not a record"), "policy", &relationship(), 0, pair).is_err());
    }

    /// Reproduces the multi-host stale-cached-policy-root race: `read_policy`
    /// hits the cache at `R_old` while a live `proof_client` read returns
    /// `R_new` at `height + 1`. Evicting the stale policy entry synchronously
    /// lets attempt 2 miss cache, fetch `R_new` live alongside the ownership
    /// proof, advance the head via `accept_response`, and succeed without any
    /// `wait_for_height` block.
    #[nuclei::test]
    async fn stale_cached_policy_root_evicts_and_succeeds_on_next_attempt() {
        let r_old = B256::repeat_byte(1);
        let r_new = B256::repeat_byte(2);
        let client = MockLightClient::new(ObservedHead {
            height: 10,
            term: 0,
            module_state_root: r_old,
        });
        client
            .cache
            .insert("policy", Some(Arc::from(&b"policy"[..])), 10, r_old);

        let asked = std::cell::Cell::new(0usize);
        let heads = super::super::transport_tests::silent_heads().await;
        let outcome = super::super::verified::verified(&heads, || {
            asked.set(asked.get() + 1);
            let client = &client;
            async move {
                let (policy_height, policy_root) = client.read_policy("policy", (11, r_new));
                let (owner_height, owner_root) = (11, r_new);
                at_policy_root_synced(
                    client,
                    policy_root,
                    policy_height,
                    owner_root,
                    owner_height,
                    Some(0),
                    "ownership",
                )
                .map(|()| owner_root)
                .map_err(Failure::from)
            }
        })
        .await;

        assert_eq!(outcome.unwrap(), r_new);
        assert_eq!(asked.get(), 2, "must succeed on retry after cache eviction");
        assert!(client.cache.get("policy", 10, r_old).is_none());
        assert!(client.cache.get("policy", 11, r_new).is_some());
    }

    /// A lagging replica returning `found_height < policy_height` must not
    /// evict fresher cache entries valid at the current head.
    #[nuclei::test]
    async fn lagging_proof_retries_immediately_without_evicting_fresher_cache() {
        let r_lag = B256::repeat_byte(1);
        let r_cur = B256::repeat_byte(2);
        let client = MockLightClient::new(ObservedHead {
            height: 10,
            term: 0,
            module_state_root: r_cur,
        });
        client
            .cache
            .insert("policy", Some(Arc::from(&b"policy"[..])), 10, r_cur);

        let asked = std::cell::Cell::new(0usize);
        let heads = super::super::transport_tests::silent_heads().await;
        let outcome = super::super::verified::verified(&heads, || {
            asked.set(asked.get() + 1);
            let ask = asked.get();
            let client = &client;
            async move {
                let (policy_height, policy_root) = client.read_policy("policy", (10, r_cur));
                let (owner_height, owner_root) = if ask == 1 { (9, r_lag) } else { (10, r_cur) };
                at_policy_root_synced(
                    client,
                    policy_root,
                    policy_height,
                    owner_root,
                    owner_height,
                    Some(0),
                    "ownership",
                )
                .map(|()| owner_root)
                .map_err(Failure::from)
            }
        })
        .await;

        assert_eq!(outcome.unwrap(), r_cur);
        assert_eq!(asked.get(), 2);
        assert!(
            client.cache.get("policy", 10, r_cur).is_some(),
            "fresher cached policy must survive a lagging proof"
        );
    }

    /// Exercises `AcpLightClient`'s real `RootCacheSync` implementation and
    /// `light_client_err`: neither lagging nor fresher proofs block, lagging
    /// proofs preserve the cache, fresher proofs evict stale entries, genuine
    /// overtaken errors become `ProofsOvertaken`, and server-controlled RPC
    /// errors containing the overtaken phrase are never spoofed as overtaken.
    #[nuclei::test]
    async fn real_light_client_reconciles_synchronously_and_maps_overtaken_errors() {
        let r_old = B256::repeat_byte(1);
        let r_new = B256::repeat_byte(2);
        let client = edge::compat(async {
            AcpLightClient::with_transport(
                Arc::new(super::super::transport_tests::Silent::default()),
                crate::vera_rs::client::tests::trusted(),
                10,
                acp_light_client::FreshnessPolicy::default(),
            )
            .expect("light client")
        })
        .await;
        client
            .cache()
            .insert("policy", Some(Arc::from(&b"policy"[..])), 10, r_old);

        let err =
            at_policy_root_synced(&client, r_old, 10, r_new, 9, Some(0), "ownership").unwrap_err();
        assert!(matches!(err, ProviderError::ProofsOvertaken("ownership")));
        assert_eq!(
            client.cache().len(),
            1,
            "lagging proof must not evict cached policy"
        );

        let err =
            at_policy_root_synced(&client, r_old, 10, r_new, 11, Some(0), "ownership").unwrap_err();
        assert!(matches!(err, ProviderError::ProofsOvertaken("ownership")));
        assert_eq!(
            client.cache().len(),
            0,
            "fresher proof must evict stale cached policy"
        );

        let genuine: Box<dyn std::error::Error + Send + Sync> =
            "ACP state changed during verification; retry the request".into();
        let mapped = light_client_err(&client, "relationship", genuine);
        assert!(matches!(
            mapped,
            Failure::Provider(ProviderError::ProofsOvertaken("relationship"))
        ));

        let spoofed_rpc: Box<dyn std::error::Error + Send + Sync> = Box::new(TransportError::Rpc {
            method: "vera_getCurrentRecordProof",
            code: -32000,
            message: "ACP state changed during verification; retry the request".into(),
        });
        let not_overtaken = light_client_err(&client, "relationship", spoofed_rpc);
        assert!(
            matches!(&not_overtaken, Failure::Report(_)),
            "server-controlled RPC error must never spoof ProofsOvertaken"
        );
        assert!(!super::super::verified::late(&not_overtaken));

        // With a populated head, genuine overtaken evicts stale cache entries
        // against the current head while a spoofed RPC error leaves cache untouched.
        let populated = MockLightClient::new(ObservedHead {
            height: 11,
            term: 0,
            module_state_root: r_new,
        });
        populated
            .cache
            .insert("policy", Some(Arc::from(&b"policy"[..])), 10, r_old);
        let spoofed_rpc: Box<dyn std::error::Error + Send + Sync> = Box::new(TransportError::Rpc {
            method: "vera_getCurrentRecordProof",
            code: -32000,
            message: "ACP state changed during verification; retry the request".into(),
        });
        let _ = light_client_err(&populated, "policy", spoofed_rpc);
        assert_eq!(
            populated.cache.len(),
            1,
            "spoofed RPC error must not evict cache"
        );
        let genuine: Box<dyn std::error::Error + Send + Sync> =
            "ACP state changed during verification; retry the request".into();
        let mapped = light_client_err(&populated, "policy", genuine);
        assert!(matches!(
            mapped,
            Failure::Provider(ProviderError::ProofsOvertaken("policy"))
        ));
        assert_eq!(
            populated.cache.len(),
            0,
            "genuine overtaken with populated head must evict stale cache"
        );
    }

    /// A `-32002` busy `TransportError::Rpc` returned by a proof RPC inside
    /// `exact_relationship` keeps its `TransportError` cause through
    /// `light_client_err`, triggers `verified` busy retries,
    /// and maps to `ProviderError::Unavailable` (never `Query`) via
    /// `reach::read_error` if retries exhaust.
    #[nuclei::test]
    async fn busy_rpc_error_inside_exact_relationship_retries_and_maps_to_unavailable() {
        let client = edge::compat(async {
            AcpLightClient::with_transport(
                Arc::new(super::super::transport_tests::Silent::default()),
                crate::vera_rs::client::tests::trusted(),
                10,
                acp_light_client::FreshnessPolicy::default(),
            )
            .expect("light client")
        })
        .await;
        let busy_report = || -> Failure {
            let err: Box<dyn std::error::Error + Send + Sync> = Box::new(TransportError::Rpc {
                method: "vera_getCurrentPolicyPrefixProof",
                code: -32002,
                message: "proof slots taken".into(),
            });
            light_client_err(&client, "relationship", err)
        };

        let asked = std::cell::Cell::new(0usize);
        let outcome = super::super::verified::verified(client.header_chain(), || {
            asked.set(asked.get() + 1);
            let ask = asked.get();
            async move {
                if ask == 1 {
                    Err(busy_report())
                } else {
                    Ok(true)
                }
            }
        })
        .await;
        assert!(outcome.unwrap());
        assert_eq!(asked.get(), 2, "busy -32002 must retry through verified");

        let exhausted = busy_report();
        let cause = std::error::Error::source(&exhausted).expect("proof report");
        assert!(matches!(
            cause
                .source()
                .and_then(|root| root.downcast_ref::<TransportError>()),
            Some(TransportError::Rpc { code: -32002, .. })
        ));
        assert!(super::super::verified::late(&exhausted));
        let mapped = super::super::reach::read_error(&client, "transport sentinel", exhausted);
        assert!(
            matches!(mapped, ProviderError::Unavailable(_)),
            "exhausted -32002 must map to Unavailable, got {mapped:?}"
        );
    }

    /// `light_block_term` decodes the consensus term from a verified
    /// `LightBlock`; a voided Term-0 object proof must not evict valid Term-1
    /// cache entries, while a same-height Term-1 proof evicts stale Term-0
    /// cache entries.
    #[test]
    fn light_block_term_decodes_term_and_guards_term_switch_cache_invalidation() {
        use commonware_codec::Encode as _;

        let encoded_light = |height: u64, term: u64, root: B256| -> LightBlock {
            let ancestry = (0..height).fold(vera_domain::Ancestry::default(), |acc, h| {
                acc.extended(h, &vera_domain::BlockId(B256::ZERO))
                    .expect("ancestry step")
            });
            let block = Block {
                context: Block::genesis_context(),
                parent: vera_domain::BlockId(B256::ZERO),
                height,
                ancestry,
                timestamp: 1,
                term,
                module_state_root: root,
                txs: Vec::new(),
                payload: None,
                native_targets: Default::default(),
                receipt_commitment: B256::ZERO,
            };
            LightBlock {
                block_hash: format!("{:#x}", B256::repeat_byte(term as u8 + 1)),
                parent_hash: format!("{:#x}", B256::ZERO),
                height,
                timestamp: 1,
                module_state_root: format!("{root:#x}"),
                epoch: 0,
                view: 1,
                parent_view: 0,
                block: format!("0x{}", hex::encode(block.encode())),
                descendants: Vec::new(),
                finalization: "0x00".into(),
                epoch_material: "0x00".into(),
            }
        };

        let r_t0 = B256::repeat_byte(0x10);
        let r_t1 = B256::repeat_byte(0x20);
        let t0_light = encoded_light(100, 0, r_t0);
        let t1_light = encoded_light(100, 1, r_t1);
        assert_eq!(light_block_term(&t0_light).unwrap(), 0);
        assert_eq!(light_block_term(&t1_light).unwrap(), 1);

        // Client is on Term 1 (height 92); a voided Term-0 object proof at
        // height 100 must NOT evict valid Term-1 cache entries.
        let term1_client = MockLightClient::new(ObservedHead {
            height: 92,
            term: 1,
            module_state_root: r_t1,
        });
        term1_client
            .cache
            .insert("policy", Some(Arc::from(&b"policy"[..])), 92, r_t1);
        let err = at_policy_root_synced(
            &term1_client,
            r_t1,
            92,
            r_t0,
            t0_light.height,
            Some(light_block_term(&t0_light).unwrap()),
            "object",
        )
        .unwrap_err();
        assert!(matches!(err, ProviderError::ProofsOvertaken("object")));
        assert!(
            term1_client.cache.get("policy", 92, r_t1).is_some(),
            "voided Term-0 object proof must not evict Term-1 cache"
        );

        // Client is still on Term 0 (height 100); a same-height Term-1 object
        // proof at height 100 MUST evict stale Term-0 cache entries.
        let term0_client = MockLightClient::new(ObservedHead {
            height: 100,
            term: 0,
            module_state_root: r_t0,
        });
        term0_client
            .cache
            .insert("policy", Some(Arc::from(&b"policy"[..])), 100, r_t0);
        let err = at_policy_root_synced(
            &term0_client,
            r_t0,
            100,
            r_t1,
            t1_light.height,
            Some(light_block_term(&t1_light).unwrap()),
            "object",
        )
        .unwrap_err();
        assert!(matches!(err, ProviderError::ProofsOvertaken("object")));
        assert!(
            term0_client.cache.get("policy", 100, r_t0).is_none(),
            "same-height Term-1 object proof must evict stale Term-0 cache"
        );
    }

    fn test_policy_record(policy_id: &str) -> PolicyRecord {
        let raw_policy = "name: test\nresources:\n  - name: users\n    relations:\n      - name: reader\n        types:\n          - actor\n";
        let compiled = vera_modules::acp::AcpModule::validate_policy_definition(
            raw_policy,
            vera_modules::acp::types::PolicyMarshalingType::ShortYaml,
        )
        .expect("policy compiles");
        let policy_hash = vera_modules::acp::types::PolicyHash(compiled.hash.0);
        let mut policy = compiled.policy;
        policy.id = policy_id.into();
        let relations = vera_modules::acp::relation_generations::RelationGenerations::new(&policy)
            .expect("initial generations");
        PolicyRecord {
            policy,
            raw_policy: raw_policy.to_owned(),
            marshal_type: vera_modules::acp::types::PolicyMarshalingType::ShortYaml,
            nonce: vera_modules::acp::types::PolicyNonce([0; 32]),
            policy_hash,
            relations,
            supplied_metadata: vera_modules::acp::types::SuppliedMetadata::default(),
            last_modified: None,
            metadata: vera_modules::acp::types::RecordMetadata {
                owner_did: "did:key:z6Mkowner".into(),
                tx_signer: "did:key:z6Mkworker".into(),
                tx_hash: vec![0; 32],
                creation_ts: vera_modules::types::Timestamp {
                    seconds: 1,
                    block_height: 1,
                },
            },
        }
    }

    #[test]
    fn parse_policy_clamps_height_only_when_roots_match() {
        let policy_id = "11".repeat(32);
        let record = test_policy_record(&policy_id);
        let bytes = Arc::<[u8]>::from(serde_json::to_vec(&record).unwrap());
        let r_a = B256::repeat_byte(0xaa);
        let r_b = B256::repeat_byte(0xbb);
        let verified = VerifiedRecord {
            value: Some(bytes),
            module_state_root: r_a,
            verified_at_height: 95,
            proof: None,
        };

        // Matching root: height clamps up to fresh_height (100).
        let (root, height, _) = parse_policy(&policy_id, verified.clone(), 100, r_a).unwrap();
        assert_eq!(root, r_a);
        assert_eq!(height, 100);

        // Different root: height stays at verified_at_height (95).
        let (root, height, _) = parse_policy(&policy_id, verified, 100, r_b).unwrap();
        assert_eq!(root, r_a);
        assert_eq!(height, 95);
    }

    /// Wave 1 runs `read_current_object_owner` and `fetch_and_verify_record`
    /// concurrently; an unauthorized requester must still observe
    /// `RelationshipObservationDenied` even if the concurrent object lookup
    /// failed or `object_key` was invalid (`unauthorized_learns_nothing`).
    #[nuclei::test]
    async fn unauthorized_target_returns_denied_despite_concurrent_object_error() {
        let policy_id = "11".repeat(32);
        let record = test_policy_record(&policy_id);
        let r_cur = B256::repeat_byte(0xaa);
        let client = edge::compat(async {
            AcpLightClient::with_transport(
                Arc::new(super::super::transport_tests::Silent::default()),
                crate::vera_rs::client::tests::trusted(),
                10,
                acp_light_client::FreshnessPolicy::default(),
            )
            .expect("light client")
        })
        .await;
        let query = ActorRelationshipQuery {
            requester: "did:key:z6Mkother",
            policy: &policy_id,
            resource: "users",
            object: "doc-1",
            relation: "reader",
            actor: "did:key:z6Mkreader",
        };
        let target = prepare_target(
            &policy_id,
            query,
            entity_subject(query.actor).unwrap(),
            true,
        );
        let fetched = FetchedTarget {
            owner: Ok((
                SyncState {
                    height: 10,
                    timestamp: 1,
                    term: 0,
                    module_state_root: r_cur,
                    block_hash: B256::repeat_byte(0x01),
                },
                Some(Actor("did:key:z6Mkowner".parse().unwrap())),
            )),
            object: Some(Err(ProviderError::Query(
                "simulated object RPC error".into(),
            )
            .into())),
        };
        let err = resolve_target(&client, &policy_id, &record, r_cur, 10, 10, target, fetched)
            .await
            .err()
            .expect("unauthorized requester must be denied");
        assert!(
            matches!(
                &err,
                Failure::Provider(ProviderError::RelationshipObservationDenied)
            ),
            "expected RelationshipObservationDenied, got {err}"
        );

        // An invalid object_key (oversized object id) on an unauthorized target
        // must likewise return RelationshipObservationDenied, not Query.
        let oversized = "x".repeat(70_000);
        let invalid_key_target = prepare_target(
            &policy_id,
            ActorRelationshipQuery {
                object: &oversized,
                ..query
            },
            entity_subject(query.actor).unwrap(),
            true,
        );
        assert!(invalid_key_target.object_key.is_err());
        let fetched_none = FetchedTarget {
            owner: Ok((
                SyncState {
                    height: 10,
                    timestamp: 1,
                    term: 0,
                    module_state_root: r_cur,
                    block_hash: B256::repeat_byte(0x01),
                },
                Some(Actor("did:key:z6Mkowner".parse().unwrap())),
            )),
            object: None,
        };
        let err = resolve_target(
            &client,
            &policy_id,
            &record,
            r_cur,
            10,
            10,
            invalid_key_target,
            fetched_none,
        )
        .await
        .err()
        .expect("unauthorized requester with invalid object key must be denied");
        assert!(
            matches!(
                &err,
                Failure::Provider(ProviderError::RelationshipObservationDenied)
            ),
            "expected RelationshipObservationDenied, got {err}"
        );
    }
}
