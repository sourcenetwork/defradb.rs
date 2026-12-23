//! Explicit replay capability signing, validation, and local revocation.
//!
//! Capabilities are authorizer-signed tokens that allow one transport peer to
//! replay encrypted data to one target peer for one collection. Verifiers always
//! enforce sender/target/collection binding, expiry, and a maximum remaining TTL
//! so compromised authorizer keys cannot mint effectively-eternal capabilities.
//!
//! Revocation is verifier-local: each process keeps an in-memory deny-list keyed
//! by a stable digest of the signed claims and signature. Deployments that need
//! early invalidation must distribute revoked capabilities to each verifier and
//! call [`revoke_capability`], or use [`ExplicitReplayRevocationRegistry`] with
//! [`verify_capability_with_revocations`] for a custom synced deny-list.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use web_time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use crypto::{did::parse_did_key, public_key_from_bytes, sha256, Sha256Hash};
use identity::FullIdentity;
use kovan::Atom;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use regolith::sync::Lazy;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub use defra_core::merge::ExplicitReplayAuthorization;

const CAPABILITY_VERSION: u8 = 1;
const CAPABILITY_PURPOSE: &str = "explicit-replay";
pub const DEFAULT_CAPABILITY_TTL: Duration = Duration::from_secs(365 * 24 * 60 * 60);
pub const MAX_CAPABILITY_TTL: Duration = DEFAULT_CAPABILITY_TTL;

static PROCESS_REVOCATIONS: Lazy<ExplicitReplayRevocationRegistry> =
    Lazy::new(ExplicitReplayRevocationRegistry::default);

#[derive(Debug, Clone)]
struct CachedExplicitReplayCapability {
    capability: String,
    authorizer_did: String,
}

/// A peer's latest capability replacement and its latest removal snapshot.
#[derive(Debug, Clone, Default)]
struct PeerCapabilities {
    add_generation: u64,
    removal: Option<RemovalSnapshot>,
    by_collection: BTreeMap<String, CachedExplicitReplayCapability>,
}

#[derive(Debug, Clone)]
struct RemovalSnapshot {
    generation: u64,
    remaining: BTreeSet<String>,
}

/// Each target peer's capabilities live in one value swapped as a whole, so a
/// change fenced by a replicator incarnation is checked and applied in one
/// step: an older add or removal finishing later cannot undo a newer one.
#[derive(Clone)]
pub struct ExplicitReplayCapabilityCache {
    peers: Arc<HopscotchMap<String, Arc<Atom<PeerCapabilities>>, RandomState>>,
}

impl Default for ExplicitReplayCapabilityCache {
    fn default() -> Self {
        Self {
            peers: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }
}

impl ExplicitReplayCapabilityCache {
    fn peer(&self, target_peer_id: &str) -> Arc<Atom<PeerCapabilities>> {
        if let Some(peer) = self.peers.get(target_peer_id) {
            return peer;
        }
        self.peers.get_or_insert(
            target_peer_id.to_string(),
            Arc::new(Atom::new(PeerCapabilities::default())),
        )
    }

    fn cached(
        &self,
        target_peer_id: &str,
        collection_id: &str,
    ) -> Option<CachedExplicitReplayCapability> {
        self.peers
            .get(target_peer_id)?
            .load()
            .by_collection
            .get(collection_id)
            .cloned()
    }

    fn verified(
        source_peer_id: &str,
        target_peer_id: &str,
        collection_id: &str,
        capability: &str,
    ) -> Result<CachedExplicitReplayCapability> {
        let authorization =
            verify_capability(capability, source_peer_id, target_peer_id, collection_id)?;
        Ok(CachedExplicitReplayCapability {
            capability: capability.to_string(),
            authorizer_did: authorization.authorizer_did,
        })
    }

    pub fn set(
        &self,
        source_peer_id: &str,
        target_peer_id: &str,
        collection_id: &str,
        capability: &str,
    ) -> Result<()> {
        let cached = Self::verified(source_peer_id, target_peer_id, collection_id, capability)?;
        self.peer(target_peer_id).rcu(|current| {
            let mut next = current.clone();
            next.by_collection
                .insert(collection_id.to_string(), cached.clone());
            next
        });
        Ok(())
    }

    /// Replace capabilities from an add unless a newer add already applied.
    /// A newer removal limits the replacement to collections it retained.
    /// Verify every supplied capability before changing the cache.
    pub fn replace_at(
        &self,
        source_peer_id: &str,
        target_peer_id: &str,
        capabilities: &[(String, String)],
        generation: u64,
    ) -> Result<bool> {
        let verified = capabilities
            .iter()
            .map(|(collection_id, capability)| {
                Self::verified(source_peer_id, target_peer_id, collection_id, capability)
                    .map(|cached| (collection_id.clone(), cached))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut applied = false;
        self.peer(target_peer_id).rcu(|current| {
            applied = current.add_generation <= generation;
            if !applied {
                return current.clone();
            }
            let mut next = current.clone();
            next.by_collection.clear();
            let newer_removal = current
                .removal
                .as_ref()
                .filter(|removal| removal.generation > generation);
            next.by_collection.extend(
                verified
                    .iter()
                    .filter(|(collection, _)| {
                        newer_removal.is_none_or(|removal| removal.remaining.contains(collection))
                    })
                    .cloned(),
            );
            next.add_generation = generation;
            next
        });
        Ok(applied)
    }

    /// Keep capabilities for the collections in the committed removal snapshot.
    /// The full snapshot accounts for earlier removals whose applies arrived late.
    /// Generation zero is a peer with no stored replicator: nothing can be
    /// older, so it only clears state already cached and records nothing.
    pub fn retain_at(&self, target_peer_id: &str, remaining: &[String], generation: u64) -> bool {
        let removal = RemovalSnapshot {
            generation,
            remaining: remaining.iter().cloned().collect(),
        };
        let peer = match generation {
            0 => match self.peers.get(target_peer_id) {
                Some(peer) => peer,
                None => return true,
            },
            _ => self.peer(target_peer_id),
        };
        let mut applied = false;
        peer.rcu(|current| {
            applied = current.add_generation <= generation
                && current
                    .removal
                    .as_ref()
                    .is_none_or(|last| last.generation <= generation);
            if !applied {
                return current.clone();
            }
            let mut next = current.clone();
            next.by_collection
                .retain(|collection, _| removal.remaining.contains(collection));
            next.removal = Some(removal.clone());
            next
        });
        applied
    }

    pub fn clear(&self, target_peer_id: &str, collections: &[String]) {
        let Some(peer) = self.peers.get(target_peer_id) else {
            return;
        };
        peer.rcu(|current| {
            let mut next = current.clone();
            for collection_id in collections {
                next.by_collection.remove(collection_id);
            }
            next
        });
    }

    pub fn clear_all(&self, target_peer_id: &str) {
        let Some(peer) = self.peers.get(target_peer_id) else {
            return;
        };
        peer.rcu(|current| {
            let mut next = current.clone();
            next.by_collection.clear();
            next
        });
    }

    pub fn matches(
        &self,
        target_peer_id: &str,
        collection_id: &str,
        capability: Option<&str>,
    ) -> bool {
        self.cached(target_peer_id, collection_id)
            .as_ref()
            .map(|existing| existing.capability.as_str())
            == capability
    }

    pub fn attach(&self, target_peer_id: &str, request: &mut crate::PushLogRequest) {
        if request.explicit_replay_capability.is_some() {
            return;
        }

        let cached = self.cached(target_peer_id, &request.collection_id);
        if let Some(cached) = cached.filter(|cached| request.creator == cached.authorizer_did) {
            request.explicit_replay_capability = Some(cached.capability);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExplicitReplayCapabilityClaims {
    pub version: u8,
    pub purpose: String,
    pub source_peer_id: String,
    pub target_peer_id: String,
    pub collection_id: String,
    pub authorizer_did: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ExplicitReplayCapabilityEnvelope {
    claims: ExplicitReplayCapabilityClaims,
    #[serde(with = "serde_bytes")]
    signature: Vec<u8>,
}

pub struct ExplicitReplayRevocationRegistry {
    revoked_capabilities: HopscotchMap<Sha256Hash, (), RandomState>,
}

impl Default for ExplicitReplayRevocationRegistry {
    fn default() -> Self {
        Self {
            revoked_capabilities: HopscotchMap::with_hasher(RandomState::default()),
        }
    }
}

impl std::fmt::Debug for ExplicitReplayRevocationRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExplicitReplayRevocationRegistry")
            .field("revoked", &self.revoked_capabilities.len())
            .finish()
    }
}

impl ExplicitReplayRevocationRegistry {
    pub fn revoke_capability(&self, capability: &str) -> Result<bool> {
        let envelope = decode_envelope(capability)?;
        Ok(self
            .revoked_capabilities
            .insert_if_absent(capability_revocation_key(&envelope)?, ())
            .is_none())
    }

    pub fn is_capability_revoked(&self, capability: &str) -> Result<bool> {
        let envelope = decode_envelope(capability)?;
        self.is_envelope_revoked(&envelope)
    }

    fn is_envelope_revoked(&self, envelope: &ExplicitReplayCapabilityEnvelope) -> Result<bool> {
        Ok(self
            .revoked_capabilities
            .contains_key(&capability_revocation_key(envelope)?))
    }
}

fn now_unix() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|error| Error::SystemClock(error.to_string()))
}

fn encode_claims(claims: &ExplicitReplayCapabilityClaims) -> Result<Vec<u8>> {
    defra_core::cbor::to_vec(claims).map_err(|error| {
        Error::ExplicitReplayCapability(format!("failed to encode claims: {error}"))
    })
}

fn capability_revocation_key(envelope: &ExplicitReplayCapabilityEnvelope) -> Result<Sha256Hash> {
    let mut bytes = encode_claims(&envelope.claims)?;
    bytes.extend_from_slice(&envelope.signature);
    Ok(sha256(&bytes))
}

fn validate_expiration_cap(expires_at: u64) -> Result<()> {
    let now = now_unix()?;
    if expires_at.saturating_sub(now) > MAX_CAPABILITY_TTL.as_secs() {
        return Err(Error::ExplicitReplayCapability(format!(
            "expires_at {expires_at} exceeds max ttl of {} seconds",
            MAX_CAPABILITY_TTL.as_secs()
        )));
    }

    Ok(())
}

fn decode_envelope(capability: &str) -> Result<ExplicitReplayCapabilityEnvelope> {
    let bytes = URL_SAFE_NO_PAD
        .decode(capability)
        .map_err(|error| Error::ExplicitReplayCapability(format!("invalid encoding: {error}")))?;

    defra_core::cbor::from_slice(&bytes)
        .map_err(|error| Error::ExplicitReplayCapability(format!("invalid payload: {error}")))
}

fn validate_common_claims(claims: &ExplicitReplayCapabilityClaims) -> Result<()> {
    if claims.version != CAPABILITY_VERSION {
        return Err(Error::ExplicitReplayCapability(format!(
            "unsupported version {}",
            claims.version
        )));
    }

    if claims.purpose != CAPABILITY_PURPOSE {
        return Err(Error::ExplicitReplayCapability(format!(
            "unexpected purpose {}",
            claims.purpose
        )));
    }

    if claims.collection_id.is_empty() {
        return Err(Error::ExplicitReplayCapability(
            "collection was empty".to_string(),
        ));
    }

    if claims.authorizer_did.is_empty() {
        return Err(Error::ExplicitReplayCapability(
            "authorizer DID was empty".to_string(),
        ));
    }

    let now = now_unix()?;
    if claims.expires_at < now {
        return Err(Error::ExplicitReplayCapability(format!(
            "expired at {}",
            claims.expires_at
        )));
    }

    if claims.expires_at - now > MAX_CAPABILITY_TTL.as_secs() {
        return Err(Error::ExplicitReplayCapability(format!(
            "expires_at {} exceeds max ttl of {} seconds",
            claims.expires_at,
            MAX_CAPABILITY_TTL.as_secs()
        )));
    }

    Ok(())
}

fn validate_peer_binding(
    claims: &ExplicitReplayCapabilityClaims,
    source_peer_id: &str,
    target_peer_id: &str,
) -> Result<()> {
    if claims.source_peer_id != source_peer_id {
        return Err(Error::ExplicitReplayCapability(format!(
            "source {} did not match expected peer {}",
            claims.source_peer_id, source_peer_id
        )));
    }

    if claims.target_peer_id != target_peer_id {
        return Err(Error::ExplicitReplayCapability(format!(
            "target {} did not match expected peer {}",
            claims.target_peer_id, target_peer_id
        )));
    }

    Ok(())
}

fn validate_claims(
    claims: &ExplicitReplayCapabilityClaims,
    transport_sender_peer_id: &str,
    target_peer_id: &str,
    collection_id: &str,
) -> Result<()> {
    validate_common_claims(claims)?;
    validate_peer_binding(claims, transport_sender_peer_id, target_peer_id)?;
    if claims.collection_id != collection_id {
        return Err(Error::ExplicitReplayCapability(format!(
            "collection {} did not match request collection {}",
            claims.collection_id, collection_id
        )));
    }

    Ok(())
}

pub fn generate_capability<I>(
    authorizer: &I,
    source_peer_id: &str,
    target_peer_id: &str,
    collection_id: &str,
    lifetime: Duration,
) -> Result<String>
where
    I: FullIdentity,
{
    if lifetime > MAX_CAPABILITY_TTL {
        return Err(Error::ExplicitReplayCapability(format!(
            "lifetime exceeds max ttl of {} seconds",
            MAX_CAPABILITY_TTL.as_secs()
        )));
    }

    let issued_at = now_unix()?;
    let expires_at = issued_at.saturating_add(lifetime.as_secs());
    let authorizer_did = authorizer.did().map_err(|error| {
        Error::ExplicitReplayCapability(format!("failed to derive authorizer DID: {error}"))
    })?;
    let claims = ExplicitReplayCapabilityClaims {
        version: CAPABILITY_VERSION,
        purpose: CAPABILITY_PURPOSE.to_string(),
        source_peer_id: source_peer_id.to_string(),
        target_peer_id: target_peer_id.to_string(),
        collection_id: collection_id.to_string(),
        authorizer_did: authorizer_did.to_string(),
        expires_at,
    };
    generate_capability_from_claims(authorizer, claims)
}

pub fn generate_capability_from_claims<I>(
    authorizer: &I,
    claims: ExplicitReplayCapabilityClaims,
) -> Result<String>
where
    I: FullIdentity,
{
    validate_expiration_cap(claims.expires_at)?;

    let claims_bytes = encode_claims(&claims)?;
    let signature = authorizer
        .sign(&claims_bytes)
        .map_err(|error| Error::ExplicitReplayCapability(format!("failed to sign: {error}")))?;

    let envelope = ExplicitReplayCapabilityEnvelope { claims, signature };

    let envelope_bytes = defra_core::cbor::to_vec(&envelope)
        .map_err(|error| Error::ExplicitReplayCapability(format!("failed to encode: {error}")))?;

    Ok(URL_SAFE_NO_PAD.encode(envelope_bytes))
}

fn decode_authorizer_public_key(authorizer_did: &str) -> Result<Box<dyn crypto::keys::PublicKey>> {
    let (key_type, public_key_bytes) = parse_did_key(authorizer_did).map_err(|error| {
        Error::ExplicitReplayCapability(format!("invalid authorizer DID: {error}"))
    })?;
    public_key_from_bytes(key_type, &public_key_bytes).map_err(|error| {
        Error::ExplicitReplayCapability(format!("invalid authorizer key: {error}"))
    })
}

pub fn verify_capability(
    capability: &str,
    transport_sender_peer_id: &str,
    target_peer_id: &str,
    collection_id: &str,
) -> Result<ExplicitReplayAuthorization> {
    verify_capability_with_revocations(
        capability,
        transport_sender_peer_id,
        target_peer_id,
        collection_id,
        &PROCESS_REVOCATIONS,
    )
}

pub fn verify_capability_with_revocations(
    capability: &str,
    transport_sender_peer_id: &str,
    target_peer_id: &str,
    collection_id: &str,
    revocations: &ExplicitReplayRevocationRegistry,
) -> Result<ExplicitReplayAuthorization> {
    let envelope = decode_envelope(capability)?;
    validate_claims(
        &envelope.claims,
        transport_sender_peer_id,
        target_peer_id,
        collection_id,
    )?;

    verify_envelope(&envelope, revocations)?;

    Ok(authorization_from_envelope(envelope, capability))
}

/// Verify a capability presented by its target peer when requesting replay keys
/// from the source peer that originally sent the encrypted blocks.
pub fn verify_capability_for_key_request(
    capability: &str,
    source_peer_id: &str,
    transport_requester_peer_id: &str,
) -> Result<ExplicitReplayAuthorization> {
    let envelope = decode_envelope(capability)?;
    validate_common_claims(&envelope.claims)?;
    validate_peer_binding(
        &envelope.claims,
        source_peer_id,
        transport_requester_peer_id,
    )?;
    verify_envelope(&envelope, &PROCESS_REVOCATIONS)?;

    Ok(authorization_from_envelope(envelope, capability))
}

fn verify_envelope(
    envelope: &ExplicitReplayCapabilityEnvelope,
    revocations: &ExplicitReplayRevocationRegistry,
) -> Result<()> {
    let public_key = decode_authorizer_public_key(&envelope.claims.authorizer_did)?;
    let claims_bytes = encode_claims(&envelope.claims)?;
    if !public_key
        .verify(&claims_bytes, &envelope.signature)
        .map_err(|error| {
            Error::ExplicitReplayCapability(format!("signature verification error: {error}"))
        })?
    {
        return Err(Error::ExplicitReplayCapability(
            "signature verification failed".to_string(),
        ));
    }

    if revocations.is_envelope_revoked(envelope)? {
        return Err(Error::ExplicitReplayCapability(
            "capability has been revoked".to_string(),
        ));
    }

    Ok(())
}

fn authorization_from_envelope(
    envelope: ExplicitReplayCapabilityEnvelope,
    capability: &str,
) -> ExplicitReplayAuthorization {
    ExplicitReplayAuthorization {
        source_peer_id: envelope.claims.source_peer_id,
        target_peer_id: envelope.claims.target_peer_id,
        collection_id: envelope.claims.collection_id,
        authorizer_did: envelope.claims.authorizer_did,
        expires_at: envelope.claims.expires_at,
        capability: Some(capability.to_string()),
    }
}

pub fn revoke_capability(capability: &str) -> Result<bool> {
    PROCESS_REVOCATIONS.revoke_capability(capability)
}

pub fn is_capability_revoked(capability: &str) -> Result<bool> {
    PROCESS_REVOCATIONS.is_capability_revoked(capability)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::generate_ed25519;
    use identity::{Identity, RawIdentity};

    fn authorizer() -> RawIdentity {
        RawIdentity::from_private_key(generate_ed25519().unwrap()).unwrap()
    }

    fn generate_capability_from_claims_unchecked<I>(
        authorizer: &I,
        claims: ExplicitReplayCapabilityClaims,
    ) -> String
    where
        I: FullIdentity,
    {
        let claims_bytes = encode_claims(&claims).unwrap();
        let signature = authorizer.sign(&claims_bytes).unwrap();
        let envelope = ExplicitReplayCapabilityEnvelope { claims, signature };
        URL_SAFE_NO_PAD.encode(defra_core::cbor::to_vec(&envelope).unwrap())
    }

    #[test]
    fn a_removal_older_than_an_add_leaves_the_capabilities_it_cached() {
        let authorizer = authorizer();
        let capability = generate_capability(
            &authorizer,
            "peer-source",
            "peer-target",
            "collection-a",
            Duration::from_secs(60),
        )
        .unwrap();
        let cache = ExplicitReplayCapabilityCache::default();

        assert!(cache
            .replace_at(
                "peer-source",
                "peer-target",
                &[("collection-a".to_string(), capability.clone())],
                9,
            )
            .unwrap());
        assert!(!cache.retain_at("peer-target", &[], 8));
        assert!(cache.matches("peer-target", "collection-a", Some(&capability)));
        assert!(!cache
            .replace_at("peer-source", "peer-target", &[], 7)
            .unwrap());
        assert!(cache.matches("peer-target", "collection-a", Some(&capability)));

        assert!(cache.retain_at("peer-target", &[], 10));
        assert!(cache.matches("peer-target", "collection-a", None));
    }

    #[test]
    fn removing_peers_that_never_had_a_replicator_caches_nothing() {
        let cache = ExplicitReplayCapabilityCache::default();
        for n in 0..64 {
            assert!(cache.retain_at(&format!("peer-{n}"), &[], 0));
        }
        assert_eq!(cache.peers.len(), 0);
    }

    #[test]
    fn an_add_drops_the_capabilities_of_collections_its_record_leaves_out() {
        let authorizer = authorizer();
        let capability_for = |collection_id: &str| {
            generate_capability(
                &authorizer,
                "peer-source",
                "peer-target",
                collection_id,
                Duration::from_secs(60),
            )
            .unwrap()
        };
        let (capability_a, capability_b) = (
            capability_for("collection-a"),
            capability_for("collection-b"),
        );
        let cache = ExplicitReplayCapabilityCache::default();
        assert!(cache
            .replace_at(
                "peer-source",
                "peer-target",
                &[("collection-a".to_string(), capability_a.clone())],
                8,
            )
            .unwrap());

        assert!(cache
            .replace_at(
                "peer-source",
                "peer-target",
                &[("collection-b".to_string(), capability_b.clone())],
                10,
            )
            .unwrap());
        assert!(!cache.retain_at("peer-target", &["collection-b".to_string()], 9));

        assert!(cache.matches("peer-target", "collection-a", None));
        assert!(cache.matches("peer-target", "collection-b", Some(&capability_b)));
    }

    #[test]
    fn removal_snapshots_prune_capabilities_in_either_apply_order() {
        let capabilities: Vec<_> = ["users", "posts", "notes"]
            .into_iter()
            .map(|collection| {
                (
                    collection.to_owned(),
                    generate_capability(
                        &authorizer(),
                        "peer-source",
                        "peer-target",
                        collection,
                        Duration::from_secs(60),
                    )
                    .unwrap(),
                )
            })
            .collect();

        for add_applies_first in [true, false] {
            let cache = ExplicitReplayCapabilityCache::default();
            let add = || {
                assert!(cache
                    .replace_at("peer-source", "peer-target", &capabilities, 7)
                    .unwrap());
            };
            if add_applies_first {
                add();
            }
            assert!(cache.retain_at("peer-target", &["notes".into()], 9));
            assert!(!cache.retain_at("peer-target", &["posts".into(), "notes".into()], 8));
            if !add_applies_first {
                add();
            }

            assert!(cache.matches("peer-target", "users", None));
            assert!(cache.matches("peer-target", "posts", None));
            assert!(cache.matches("peer-target", "notes", Some(&capabilities[2].1)));
        }
    }

    #[test]
    fn verify_capability_accepts_valid_sender_target_and_collection() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability(
            &authorizer,
            &source_peer_id,
            "peer-target",
            "collection-a",
            Duration::from_secs(60),
        )
        .unwrap();

        let authorization =
            verify_capability(&capability, &source_peer_id, "peer-target", "collection-a").unwrap();

        assert_eq!(authorization.source_peer_id, source_peer_id);
        assert_eq!(authorization.target_peer_id, "peer-target");
        assert_eq!(authorization.collection_id, "collection-a");
        assert_eq!(
            authorization.authorizer_did,
            authorizer.did().unwrap().to_string()
        );
        assert_eq!(
            authorization.capability.as_deref(),
            Some(capability.as_str())
        );
    }

    #[test]
    fn verify_capability_for_key_request_reverses_source_and_target() {
        let authorizer = authorizer();
        let capability = generate_capability(
            &authorizer,
            "source-peer",
            "target-peer",
            "collection-a",
            Duration::from_secs(60),
        )
        .unwrap();

        let authorization =
            verify_capability_for_key_request(&capability, "source-peer", "target-peer").unwrap();
        assert_eq!(authorization.collection_id, "collection-a");
        assert!(
            verify_capability_for_key_request(&capability, "other-source", "target-peer").is_err()
        );
        assert!(
            verify_capability_for_key_request(&capability, "source-peer", "other-target").is_err()
        );
    }

    #[test]
    fn verify_capability_rejects_collection_mismatch() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability(
            &authorizer,
            &source_peer_id,
            "peer-target",
            "collection-a",
            Duration::from_secs(60),
        )
        .unwrap();

        let error = verify_capability(&capability, &source_peer_id, "peer-target", "collection-b")
            .unwrap_err();

        let msg = error.to_string();
        assert!(
            msg.contains("did not match request collection"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn verify_capability_rejects_expired_capability() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability_from_claims(
            &authorizer,
            ExplicitReplayCapabilityClaims {
                version: CAPABILITY_VERSION,
                purpose: CAPABILITY_PURPOSE.to_string(),
                source_peer_id: source_peer_id.clone(),
                target_peer_id: "peer-target".to_string(),
                collection_id: "collection-a".to_string(),
                authorizer_did: authorizer.did().unwrap().to_string(),
                expires_at: now_unix().unwrap().saturating_sub(1),
            },
        )
        .unwrap();

        let error = verify_capability(&capability, &source_peer_id, "peer-target", "collection-a")
            .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("expired"), "unexpected error: {msg}");
    }

    #[test]
    fn generate_capability_from_claims_rejects_effectively_eternal_expiry() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let error = generate_capability_from_claims(
            &authorizer,
            ExplicitReplayCapabilityClaims {
                version: CAPABILITY_VERSION,
                purpose: CAPABILITY_PURPOSE.to_string(),
                source_peer_id,
                target_peer_id: "peer-target".to_string(),
                collection_id: "collection-a".to_string(),
                authorizer_did: authorizer.did().unwrap().to_string(),
                expires_at: u64::MAX,
            },
        )
        .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("max ttl"), "unexpected error: {msg}");
    }

    #[test]
    fn verify_capability_rejects_effectively_eternal_expiry() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability_from_claims_unchecked(
            &authorizer,
            ExplicitReplayCapabilityClaims {
                version: CAPABILITY_VERSION,
                purpose: CAPABILITY_PURPOSE.to_string(),
                source_peer_id: source_peer_id.clone(),
                target_peer_id: "peer-target".to_string(),
                collection_id: "collection-a".to_string(),
                authorizer_did: authorizer.did().unwrap().to_string(),
                expires_at: u64::MAX,
            },
        );

        let error = verify_capability(&capability, &source_peer_id, "peer-target", "collection-a")
            .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("max ttl"), "unexpected error: {msg}");
    }

    #[test]
    fn generate_capability_rejects_lifetime_past_max_ttl() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let error = generate_capability(
            &authorizer,
            &source_peer_id,
            "peer-target",
            "collection-a",
            MAX_CAPABILITY_TTL + Duration::from_secs(1),
        )
        .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("max ttl"), "unexpected error: {msg}");
    }

    #[test]
    fn verify_capability_rejects_expiry_past_max_ttl() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability_from_claims_unchecked(
            &authorizer,
            ExplicitReplayCapabilityClaims {
                version: CAPABILITY_VERSION,
                purpose: CAPABILITY_PURPOSE.to_string(),
                source_peer_id: source_peer_id.clone(),
                target_peer_id: "peer-target".to_string(),
                collection_id: "collection-a".to_string(),
                authorizer_did: authorizer.did().unwrap().to_string(),
                expires_at: now_unix()
                    .unwrap()
                    .saturating_add(MAX_CAPABILITY_TTL.as_secs())
                    .saturating_add(60),
            },
        );

        let error = verify_capability(&capability, &source_peer_id, "peer-target", "collection-a")
            .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("max ttl"), "unexpected error: {msg}");
    }

    #[test]
    fn verify_capability_accepts_expiry_within_max_ttl() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability(
            &authorizer,
            &source_peer_id,
            "peer-target",
            "collection-a",
            MAX_CAPABILITY_TTL,
        )
        .unwrap();

        let authorization =
            verify_capability(&capability, &source_peer_id, "peer-target", "collection-a").unwrap();

        assert_eq!(authorization.collection_id, "collection-a");
    }

    #[test]
    fn verify_capability_rejects_revoked_capability() {
        let authorizer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability(
            &authorizer,
            &source_peer_id,
            "peer-target",
            "collection-a",
            Duration::from_secs(60),
        )
        .unwrap();
        let revocations = ExplicitReplayRevocationRegistry::default();

        assert!(!revocations.is_capability_revoked(&capability).unwrap());
        assert!(revocations.revoke_capability(&capability).unwrap());
        assert!(revocations.is_capability_revoked(&capability).unwrap());

        let error = verify_capability_with_revocations(
            &capability,
            &source_peer_id,
            "peer-target",
            "collection-a",
            &revocations,
        )
        .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("revoked"), "unexpected error: {msg}");
    }

    #[test]
    fn verify_capability_rejects_wrong_authorizer_signature() {
        let claimed_authorizer = authorizer();
        let wrong_signer = authorizer();
        let source_peer_id = "peer-source".to_string();
        let capability = generate_capability_from_claims(
            &wrong_signer,
            ExplicitReplayCapabilityClaims {
                version: CAPABILITY_VERSION,
                purpose: CAPABILITY_PURPOSE.to_string(),
                source_peer_id: source_peer_id.clone(),
                target_peer_id: "peer-target".to_string(),
                collection_id: "collection-a".to_string(),
                authorizer_did: claimed_authorizer.did().unwrap().to_string(),
                expires_at: now_unix().unwrap().saturating_add(60),
            },
        )
        .unwrap();

        let error = verify_capability(&capability, &source_peer_id, "peer-target", "collection-a")
            .unwrap_err();

        let msg = error.to_string();
        assert!(msg.contains("signature"), "unexpected error: {msg}");
    }
}
