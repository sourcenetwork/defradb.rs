use super::*;
use crate::context::RequestContext;
use crate::memory_store::MemoryKeyStore;
use crate::transport::{EncodedFetchRequest, IncomingHandler, KeyTransport, TransportReplyStream};
use crate::types::KeyScope;
use kovan_queue::seg_queue::SegQueue;
use std::sync::Arc;

struct AnyDocResolver;
#[async_trait::async_trait]
impl BlockDocIDResolver for AnyDocResolver {
    async fn owners_of_block(&self, _: &EncryptionCid) -> crate::Result<Vec<crate::BlockOwner>> {
        Ok(vec![crate::BlockOwner {
            doc_id: "bae-test-doc".to_string(),
            block_collection_id: "collection-a".to_string(),
        }])
    }
}

fn any_doc_resolver() -> Arc<dyn BlockDocIDResolver> {
    Arc::new(AnyDocResolver)
}

struct AllowAll;
#[async_trait::async_trait]
impl crate::policy::AccessPolicy for AllowAll {
    async fn check_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Allow)
    }
    async fn check_node_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Allow)
    }
}

struct DenyAll;
#[async_trait::async_trait]
impl crate::policy::AccessPolicy for DenyAll {
    async fn check_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Deny)
    }
    async fn check_node_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Deny)
    }
}

struct AllowActor(identity::Did);
#[async_trait::async_trait]
impl crate::policy::AccessPolicy for AllowActor {
    async fn check_release(
        &self,
        actor: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(if actor == Some(&self.0) {
            crate::PolicyDecision::Allow
        } else {
            crate::PolicyDecision::Deny
        })
    }

    async fn check_node_release(
        &self,
        actor: Option<&identity::Did>,
        scope: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        self.check_release(actor, scope).await
    }
}

struct AllowDelegatedActor {
    actor: identity::Did,
    collection_id: String,
}

#[async_trait::async_trait]
impl crate::policy::AccessPolicy for AllowDelegatedActor {
    async fn check_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Deny)
    }

    async fn check_delegated_release(
        &self,
        actor: &identity::Did,
        _: &KeyScope,
        collection_id: &str,
        _: &str,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(
            if actor == &self.actor && collection_id == self.collection_id {
                crate::PolicyDecision::Allow
            } else {
                crate::PolicyDecision::Deny
            },
        )
    }

    async fn check_node_release(
        &self,
        _: Option<&identity::Did>,
        _: &KeyScope,
    ) -> crate::Result<crate::PolicyDecision> {
        Ok(crate::PolicyDecision::Deny)
    }
}

/// The seed of the requester's X-Wing key in tests that prepare a reply.
const REQUESTER_SEED: [u8; 32] = [3; 32];

fn node_did() -> identity::Did {
    "did:key:znode".parse().unwrap()
}

#[test]
fn generate_returns_cid_and_plain_key() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(store, vec![], policy, any_doc_resolver(), node_did());
        let ctx = RequestContext::anonymous();
        let (cid, key) = kms
            .generate_key(
                &ctx,
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(key.len(), 32);
        // After generate, get_keys returns the same key locally.
        let results = kms.get_keys(&ctx, &[cid]).await.unwrap();
        let map = results.wait_all().await.unwrap();
        assert_eq!(map[&cid], key);
    })
    .unwrap()
}

#[test]
fn get_keys_missing_returns_unavailable() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(store, vec![], policy, any_doc_resolver(), node_did());
        let ctx = RequestContext::anonymous();
        let cid: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();
        let results = kms.get_keys(&ctx, &[cid]).await.unwrap();
        let mut rx = results.into_receiver();
        let first = rx.recv().await.unwrap();
        assert!(matches!(first, Err(crate::Error::KeyUnavailable)));
    })
    .unwrap()
}

#[test]
fn get_keys_local_with_deny_policy_returns_access_denied() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let allow: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms_gen = DefraKms::new(store.clone(), vec![], allow, any_doc_resolver(), node_did());
        let ctx = RequestContext::anonymous();
        let (cid, _) = kms_gen
            .generate_key(
                &ctx,
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let deny: Arc<dyn crate::policy::AccessPolicy> = Arc::new(DenyAll);
        let kms_check = DefraKms::new(store, vec![], deny, any_doc_resolver(), node_did());
        let results = kms_check.get_keys(&ctx, &[cid]).await.unwrap();
        let mut rx = results.into_receiver();
        let first = rx.recv().await.unwrap();
        assert!(matches!(first, Err(crate::Error::AccessDenied { .. })));
    })
    .unwrap()
}

#[test]
fn serve_request_returns_block_bytes_sealed_under_x_wing() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store.clone(),
            vec![],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        kms.set_local_peer_id("peer-1".into());
        let ctx = RequestContext::anonymous();
        let (cid, _) = kms
            .generate_key(
                &ctx,
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let req_pub = requester.encapsulation_key().advertise();
        let req = crate::wire::FetchEncryptionKeyRequest {
            identity: b"did:key:zalice".to_vec(),
            links: vec![cid.to_bytes()],
            ephemeral_public_key: req_pub.clone(),
            explicit_replay_capability: None,
        };
        let from = crate::service::PeerIdentity {
            peer_id: "peer-1".into(),
            authenticated_did: Some("did:key:zalice".parse().unwrap()),
            explicit_replay_authorization: None,
        };
        let reply = kms.serve_request(from, req).await.unwrap();
        assert_eq!(reply.links.len(), 1);
        assert_eq!(reply.blocks.len(), 1);
        assert_eq!(reply.ephemeral_public_key.len(), 1121);
        assert_eq!(reply.ephemeral_public_key[0], 2);
        assert_eq!(reply.blocks[0][0], 2);
        let unwrapped =
            crate::key_envelope::open_reply(&requester, &reply.ephemeral_public_key, "peer-1")
                .unwrap()
                .open(&reply.blocks[0], &cid.to_bytes())
                .unwrap();
        let block = defra_core::Encryption::from_dag_cbor(&unwrapped).unwrap();

        assert_eq!(block.key.len(), 32);
    })
    .unwrap()
}

#[test]
fn serve_request_authorizes_authenticated_peer_not_claimed_identity() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let generator = DefraKms::new(
            store.clone(),
            vec![],
            Arc::new(AllowAll),
            any_doc_resolver(),
            node_did(),
        );
        let (cid, _) = generator
            .generate_key(
                &RequestContext::anonymous(),
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let allowed_did: identity::Did = "did:key:zallowed".parse().unwrap();
        let kms = DefraKms::new(
            store,
            vec![],
            Arc::new(AllowActor(allowed_did.clone())),
            any_doc_resolver(),
            node_did(),
        );
        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let request = crate::wire::FetchEncryptionKeyRequest {
            identity: allowed_did.to_string().into_bytes(),
            links: vec![cid.to_bytes()],
            ephemeral_public_key: requester.encapsulation_key().advertise(),
            explicit_replay_capability: None,
        };

        let denied = kms
            .serve_request(
                crate::service::PeerIdentity {
                    peer_id: "attacker-peer".into(),
                    authenticated_did: Some("did:key:zattacker".parse().unwrap()),
                    explicit_replay_authorization: None,
                },
                request.clone(),
            )
            .await
            .unwrap();
        assert!(denied.links.is_empty());
        assert!(denied.blocks.is_empty());

        let allowed = kms
            .serve_request(
                crate::service::PeerIdentity {
                    peer_id: "allowed-peer".into(),
                    authenticated_did: Some(allowed_did),
                    explicit_replay_authorization: None,
                },
                request,
            )
            .await
            .unwrap();
        assert_eq!(allowed.links, vec![cid.to_bytes()]);
        assert_eq!(allowed.blocks.len(), 1);
    })
    .unwrap()
}

#[test]
fn serve_request_accepts_collection_bound_replay_delegation() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let generator = DefraKms::new(
            store.clone(),
            vec![],
            Arc::new(AllowAll),
            any_doc_resolver(),
            node_did(),
        );
        let (cid, _) = generator
            .generate_key(
                &RequestContext::anonymous(),
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let authorizer: identity::Did = "did:key:zauthorizer".parse().unwrap();
        let kms = DefraKms::new(
            store,
            vec![],
            Arc::new(AllowDelegatedActor {
                actor: authorizer.clone(),
                collection_id: "collection-a".into(),
            }),
            any_doc_resolver(),
            node_did(),
        );
        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let request = crate::wire::FetchEncryptionKeyRequest {
            identity: b"did:key:zrequester-node".to_vec(),
            links: vec![cid.to_bytes()],
            ephemeral_public_key: requester.encapsulation_key().advertise(),
            explicit_replay_capability: Some("signed-capability".into()),
        };
        let peer = |collection_id: &str| crate::service::PeerIdentity {
            peer_id: "target-peer".into(),
            authenticated_did: Some("did:key:zrequester-node".parse().unwrap()),
            explicit_replay_authorization: Some(defra_core::merge::ExplicitReplayAuthorization {
                source_peer_id: "source-peer".into(),
                target_peer_id: "target-peer".into(),
                collection_id: collection_id.into(),
                authorizer_did: authorizer.to_string(),
                expires_at: u64::MAX,
                capability: Some("signed-capability".into()),
            }),
        };

        let denied = kms
            .serve_request(peer("collection-b"), request.clone())
            .await
            .unwrap();
        assert!(denied.links.is_empty());

        let allowed = kms
            .serve_request(peer("collection-a"), request)
            .await
            .unwrap();
        assert_eq!(allowed.links, vec![cid.to_bytes()]);
    })
    .unwrap()
}

#[test]
fn serve_request_skips_unknown_cids() {
    workers::block_on(async {
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(store, vec![], policy, any_doc_resolver(), node_did());
        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let unknown: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();
        let req = crate::wire::FetchEncryptionKeyRequest {
            identity: b"did:key:zalice".to_vec(),
            links: vec![unknown.to_bytes()],
            ephemeral_public_key: requester.encapsulation_key().advertise(),
            explicit_replay_capability: None,
        };
        let from = crate::service::PeerIdentity {
            peer_id: "peer-1".into(),
            authenticated_did: Some("did:key:zalice".parse().unwrap()),
            explicit_replay_authorization: None,
        };
        let reply = kms.serve_request(from, req).await.unwrap();
        assert!(reply.links.is_empty());
        assert!(reply.blocks.is_empty());
    })
    .unwrap()
}

struct FakeTransport {
    // A one-shot canned reply: pushed once at construction, popped once by
    // the single `send_request` call each test drives.
    reply: SegQueue<crate::Result<(crate::wire::FetchEncryptionKeyReply, String)>>,
}

impl FakeTransport {
    fn new(reply: crate::Result<(crate::wire::FetchEncryptionKeyReply, String)>) -> Self {
        let queue = SegQueue::new();
        queue.push(reply);
        Self { reply: queue }
    }
}

#[async_trait::async_trait]
impl KeyTransport for FakeTransport {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn send_request(&self, _: EncodedFetchRequest) -> crate::Result<TransportReplyStream> {
        let (tx, rx) = crate::transport_reply_channel(1);
        if let Some(r) = self.reply.pop() {
            let _ = tx.send(r).await;
        }
        Ok(rx)
    }
    fn install_handler(&self, _: Arc<dyn IncomingHandler>) {}
}

struct RecordingTransport {
    payload: AtomOption<Vec<u8>>,
}

#[async_trait::async_trait]
impl KeyTransport for RecordingTransport {
    fn name(&self) -> &'static str {
        "recording"
    }

    async fn send_request(
        &self,
        request: EncodedFetchRequest,
    ) -> crate::Result<TransportReplyStream> {
        self.payload.store_some(request.payload);
        let (_tx, rx) = crate::transport_reply_channel(1);
        Ok(rx)
    }

    fn install_handler(&self, _: Arc<dyn IncomingHandler>) {}
}

#[test]
fn get_keys_identifies_the_requesting_node_on_the_wire() {
    workers::block_on(async {
        let transport = Arc::new(RecordingTransport {
            payload: AtomOption::none(),
        });
        let node = node_did();
        let kms = DefraKms::new(
            Arc::new(MemoryKeyStore::new()),
            vec![transport.clone()],
            Arc::new(AllowAll),
            any_doc_resolver(),
            node.clone(),
        );
        let cid: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();
        let user: identity::Did = "did:key:zuser".parse().unwrap();

        let results = kms
            .get_keys(&RequestContext::with_user(user.clone()), &[cid])
            .await
            .unwrap();
        drop(results);

        let payload = transport
            .payload
            .load()
            .map(|g| (*g).clone())
            .expect("transport must receive a request");
        let request: crate::FetchEncryptionKeyRequest =
            defra_core::cbor::from_slice(&payload).unwrap();
        assert_eq!(request.identity, node.to_string().into_bytes());
        assert_ne!(request.identity, user.to_string().into_bytes());
        // The request advertises a fresh X-Wing key, led by the version, and
        // no X25519 key an older responder could wrap to.
        assert_eq!(request.ephemeral_public_key.len(), 1217);
        assert_eq!(request.ephemeral_public_key[0], 2);
        crypto::XWingEncapsulationKey::from_advertised(&request.ephemeral_public_key).unwrap();
    })
    .unwrap()
}

#[test]
fn get_keys_fans_out_when_local_miss() {
    workers::block_on(async {
        // Peer KMS produces a reply for some CID.
        let peer_store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let peer_policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let peer_kms = DefraKms::new(
            peer_store,
            vec![],
            peer_policy,
            any_doc_resolver(),
            node_did(),
        );
        peer_kms.set_local_peer_id("peer".into());
        let ctx = RequestContext::anonymous();
        let (peer_cid, _) = peer_kms
            .generate_key(
                &ctx,
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let req = crate::wire::FetchEncryptionKeyRequest {
            identity: b"did:key:znode".to_vec(),
            links: vec![peer_cid.to_bytes()],
            ephemeral_public_key: requester.encapsulation_key().advertise(),
            explicit_replay_capability: None,
        };
        let reply = peer_kms
            .serve_request(
                crate::service::PeerIdentity {
                    peer_id: "peer".into(),
                    authenticated_did: Some("did:key:znode".parse().unwrap()),
                    explicit_replay_authorization: None,
                },
                req,
            )
            .await
            .unwrap();

        // Local empty KMS with a fake transport carrying the reply + the
        // responder peer id (same one the serve side bound into the AAD).
        let fake = FakeTransport::new(Ok((reply, "peer".to_string())));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(fake)],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        kms.set_recipient_seed_for_test(REQUESTER_SEED);

        let results = kms.get_keys(&ctx, &[peer_cid]).await.unwrap();
        let map = results.wait_all().await.unwrap();
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&peer_cid));
    })
    .unwrap()
}

#[test]
fn get_keys_ignores_failed_transport_when_another_resolves_key() {
    workers::block_on(async {
        let peer_store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let peer_policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let peer_kms = DefraKms::new(
            peer_store,
            vec![],
            peer_policy,
            any_doc_resolver(),
            node_did(),
        );
        peer_kms.set_local_peer_id("peer".into());
        let ctx = RequestContext::anonymous();
        let (peer_cid, _) = peer_kms
            .generate_key(
                &ctx,
                KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let req = crate::wire::FetchEncryptionKeyRequest {
            identity: b"did:key:znode".to_vec(),
            links: vec![peer_cid.to_bytes()],
            ephemeral_public_key: requester.encapsulation_key().advertise(),
            explicit_replay_capability: None,
        };
        let reply = peer_kms
            .serve_request(
                crate::service::PeerIdentity {
                    peer_id: "peer".into(),
                    authenticated_did: Some("did:key:znode".parse().unwrap()),
                    explicit_replay_authorization: None,
                },
                req,
            )
            .await
            .unwrap();
        let failed = FakeTransport::new(Err(crate::Error::KeyUnavailable));
        let resolved = FakeTransport::new(Ok((reply, "peer".to_string())));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(failed), Arc::new(resolved)],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        kms.set_recipient_seed_for_test(REQUESTER_SEED);

        let map = kms
            .get_keys(&ctx, &[peer_cid])
            .await
            .unwrap()
            .wait_all()
            .await
            .unwrap();

        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&peer_cid));
    })
    .unwrap()
}

#[test]
fn get_keys_propagates_transport_timeout() {
    workers::block_on(async {
        let fake = FakeTransport::new(Err(crate::Error::KeyUnavailable));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(fake)],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        let cid: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();

        let result = kms
            .get_keys(&RequestContext::anonymous(), &[cid])
            .await
            .unwrap()
            .wait_all()
            .await;

        assert!(matches!(result, Err(crate::Error::KeyUnavailable)));
    })
    .unwrap()
}

#[test]
fn get_keys_maps_empty_peer_reply_to_unavailable() {
    workers::block_on(async {
        let fake = FakeTransport::new(Ok((
            crate::FetchEncryptionKeyReply {
                links: vec![],
                blocks: vec![],
                ephemeral_public_key: vec![],
            },
            "peer".to_string(),
        )));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(fake)],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        let cid: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();

        let result = kms
            .get_keys(&RequestContext::anonymous(), &[cid])
            .await
            .unwrap()
            .wait_all()
            .await;

        assert!(matches!(result, Err(crate::Error::KeyUnavailable)));
    })
    .unwrap()
}

#[test]
fn get_keys_rejects_reply_length_mismatch() {
    workers::block_on(async {
        let cid: crate::EncryptionCid =
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
                .parse()
                .unwrap();
        let fake = FakeTransport::new(Ok((
            crate::FetchEncryptionKeyReply {
                links: vec![cid.to_bytes()],
                blocks: vec![],
                ephemeral_public_key: vec![],
            },
            "peer".to_string(),
        )));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(fake)],
            policy,
            any_doc_resolver(),
            node_did(),
        );

        let result = kms
            .get_keys(&RequestContext::anonymous(), &[cid])
            .await
            .unwrap()
            .wait_all()
            .await;

        assert!(matches!(result, Err(crate::Error::Crypto(_))));
    })
    .unwrap()
}

#[test]
fn get_keys_rejects_encryption_block_with_mismatched_cid() {
    workers::block_on(async {
        let requester = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED);
        let requester_pub = requester.encapsulation_key().advertise();
        let actual_block = defra_core::Encryption::new(vec![7u8; 32]);
        let actual_bytes = actual_block.to_dag_cbor().unwrap();
        let requested_cid = defra_core::Encryption::new(vec![8u8; 32])
            .generate_cid()
            .unwrap();
        let (sealer, encapsulation) =
            crate::key_envelope::seal_reply(&requester_pub, "peer").unwrap();
        let reply = crate::FetchEncryptionKeyReply {
            links: vec![requested_cid.to_bytes()],
            blocks: vec![sealer.seal(&actual_bytes, &requested_cid.to_bytes())],
            ephemeral_public_key: encapsulation,
        };
        let fake = FakeTransport::new(Ok((reply, "peer".to_string())));
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let inspect_store = Arc::clone(&store);
        let policy: Arc<dyn crate::policy::AccessPolicy> = Arc::new(AllowAll);
        let kms = DefraKms::new(
            store,
            vec![Arc::new(fake)],
            policy,
            any_doc_resolver(),
            node_did(),
        );
        kms.set_recipient_seed_for_test(REQUESTER_SEED);

        let result = kms
            .get_keys(&RequestContext::anonymous(), &[requested_cid])
            .await
            .unwrap()
            .wait_all()
            .await;

        assert!(matches!(result, Err(crate::Error::Crypto(_))));
        assert!(inspect_store.get(&requested_cid).await.unwrap().is_none());
    })
    .unwrap()
}

/// A key holder with one document key, and the CID of that key.
async fn key_holder() -> (DefraKms, EncryptionCid) {
    let kms = DefraKms::new(
        Arc::new(MemoryKeyStore::new()),
        vec![],
        Arc::new(AllowAll),
        any_doc_resolver(),
        node_did(),
    );
    kms.set_local_peer_id("peer".into());
    let (cid, _) = kms
        .generate_key(
            &RequestContext::anonymous(),
            KeyScope::Document {
                doc_id: "d1".into(),
                field: None,
            },
        )
        .await
        .unwrap();
    (kms, cid)
}

fn request_with_key(cid: &EncryptionCid, key: Vec<u8>) -> crate::FetchEncryptionKeyRequest {
    crate::FetchEncryptionKeyRequest {
        identity: b"did:key:znode".to_vec(),
        links: vec![cid.to_bytes()],
        ephemeral_public_key: key,
        explicit_replay_capability: None,
    }
}

fn from_node() -> crate::service::PeerIdentity {
    crate::service::PeerIdentity {
        peer_id: "requester".into(),
        authenticated_did: Some("did:key:znode".parse().unwrap()),
        explicit_replay_authorization: None,
    }
}

#[test]
fn a_request_without_an_x_wing_key_is_refused_without_key_material() {
    workers::block_on(async {
        let (kms, cid) = key_holder().await;
        let advertised = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED)
            .encapsulation_key()
            .advertise();
        let released = kms
            .serve_request(from_node(), request_with_key(&cid, advertised.clone()))
            .await
            .unwrap();
        assert_eq!(released.blocks.len(), 1, "the same key is released to an X-Wing request");

        let mut other_version = advertised;
        other_version[0] = 3;
        for (key, refusal) in [
            (vec![9; 32], crypto::EnvelopeError::ClassicalRecipientKey),
            (vec![], crypto::EnvelopeError::MissingRecipientKey),
            (other_version, crypto::EnvelopeError::UnsupportedVersion(3)),
        ] {
            let refused = kms
                .serve_request(from_node(), request_with_key(&cid, key))
                .await;
            assert!(
                matches!(&refused, Err(crate::Error::KeyEnvelope(reason)) if *reason == refusal),
                "{refused:?}"
            );
        }
        assert_eq!(
            crate::Error::KeyEnvelope(crypto::EnvelopeError::ClassicalRecipientKey).to_string(),
            "key envelope refused: only an X25519 key was advertised, not an X-Wing encapsulation key"
        );
    })
    .unwrap()
}

/// Asks for `cid` through a transport answering `reply`, with the
/// requester's key seeded by [`REQUESTER_SEED`]; the outcome and whether the
/// key was stored.
async fn ask(
    cid: EncryptionCid,
    reply: crate::FetchEncryptionKeyReply,
) -> (crate::Result<()>, bool) {
    let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
    let kms = DefraKms::new(
        Arc::clone(&store),
        vec![Arc::new(FakeTransport::new(Ok((
            reply,
            "peer".to_string(),
        ))))],
        Arc::new(AllowAll),
        any_doc_resolver(),
        node_did(),
    );
    kms.set_recipient_seed_for_test(REQUESTER_SEED);
    let result = kms
        .get_keys(&RequestContext::anonymous(), &[cid])
        .await
        .unwrap()
        .wait_all()
        .await
        .map(drop);
    (result, store.get(&cid).await.unwrap().is_some())
}

/// The holder's reply to an X-Wing request from [`REQUESTER_SEED`].
async fn hybrid_reply() -> (EncryptionCid, crate::FetchEncryptionKeyReply) {
    let (kms, cid) = key_holder().await;
    let advertised = crypto::XWingDecapsulationKey::from_seed(&REQUESTER_SEED)
        .encapsulation_key()
        .advertise();
    let reply = kms
        .serve_request(from_node(), request_with_key(&cid, advertised))
        .await
        .unwrap();
    (cid, reply)
}

#[test]
fn a_hybrid_reply_releases_the_key() {
    workers::block_on(async {
        let (cid, reply) = hybrid_reply().await;
        let (result, stored) = ask(cid, reply).await;
        assert!(result.is_ok(), "{result:?}");
        assert!(stored);
    })
    .unwrap()
}

#[test]
fn a_classical_reply_is_refused_and_nothing_is_stored() {
    workers::block_on(async {
        let (cid, mut reply) = hybrid_reply().await;
        reply.ephemeral_public_key = vec![9; 32];
        let (result, stored) = ask(cid, reply).await;
        assert!(
            matches!(
                result,
                Err(crate::Error::KeyEnvelope(
                    crypto::EnvelopeError::ClassicalEnvelope
                ))
            ),
            "{result:?}"
        );
        assert!(!stored);
    })
    .unwrap()
}

#[test]
fn a_sealed_key_of_another_version_is_refused() {
    workers::block_on(async {
        let (cid, mut reply) = hybrid_reply().await;
        reply.blocks[0][0] = 1;
        let (result, stored) = ask(cid, reply).await;
        assert!(
            matches!(
                result,
                Err(crate::Error::KeyEnvelope(
                    crypto::EnvelopeError::UnsupportedVersion(1)
                ))
            ),
            "{result:?}"
        );
        assert!(!stored);
    })
    .unwrap()
}

#[test]
fn a_tampered_sealed_key_or_encapsulation_fails_authentication() {
    workers::block_on(async {
        for tamper in [
            |reply: &mut crate::FetchEncryptionKeyReply| {
                let last = reply.blocks[0].len() - 1;
                reply.blocks[0][last] ^= 1;
            },
            |reply: &mut crate::FetchEncryptionKeyReply| reply.blocks[0][20] ^= 1,
            |reply: &mut crate::FetchEncryptionKeyReply| reply.ephemeral_public_key[5] ^= 1,
            |reply: &mut crate::FetchEncryptionKeyReply| reply.ephemeral_public_key[1120] ^= 1,
        ] {
            let (cid, mut reply) = hybrid_reply().await;
            tamper(&mut reply);
            let (result, stored) = ask(cid, reply).await;
            assert!(
                matches!(
                    result,
                    Err(crate::Error::KeyEnvelope(
                        crypto::EnvelopeError::Authentication
                    ))
                ),
                "{result:?}"
            );
            assert!(!stored);
        }
    })
    .unwrap()
}

#[test]
fn a_reply_answered_for_another_peer_fails_authentication() {
    workers::block_on(async {
        let (cid, reply) = hybrid_reply().await;
        let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
        let kms = DefraKms::new(
            Arc::clone(&store),
            vec![Arc::new(FakeTransport::new(Ok((
                reply,
                "another-peer".to_string(),
            ))))],
            Arc::new(AllowAll),
            any_doc_resolver(),
            node_did(),
        );
        kms.set_recipient_seed_for_test(REQUESTER_SEED);
        let result = kms
            .get_keys(&RequestContext::anonymous(), &[cid])
            .await
            .unwrap()
            .wait_all()
            .await;
        assert!(
            matches!(
                result,
                Err(crate::Error::KeyEnvelope(
                    crypto::EnvelopeError::Authentication
                ))
            ),
            "{result:?}"
        );
        assert!(store.get(&cid).await.unwrap().is_none());
    })
    .unwrap()
}
