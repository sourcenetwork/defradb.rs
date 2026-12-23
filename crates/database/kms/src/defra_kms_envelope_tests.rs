//! The X-Wing envelope between a key holder and a requester: a reply opens
//! only as sealed, and a refused or tampered one stores nothing.

use super::*;
use crypto::encryption::hybrid_ecies::RequestKey;

/// The seed of the requester's X-Wing key in tests that prepare a reply.
const REQUESTER_SEED: [u8; 32] = [3; 32];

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

/// The holder's reply to a request from [`REQUESTER_SEED`].
async fn hybrid_reply() -> (EncryptionCid, crate::FetchEncryptionKeyReply) {
    let (kms, cid) = key_holder().await;
    let request = crate::FetchEncryptionKeyRequest {
        identity: b"did:key:znode".to_vec(),
        links: vec![cid.to_bytes()],
        ephemeral_public_key: RequestKey::from_seed(&REQUESTER_SEED).public_key(),
        explicit_replay_capability: None,
    };
    let from = crate::service::PeerIdentity {
        peer_id: "requester".into(),
        authenticated_did: Some("did:key:znode".parse().unwrap()),
        explicit_replay_authorization: None,
    };
    (cid, kms.serve_request(from, request).await.unwrap())
}

/// Asks for `cid` through a transport that answers `reply` as `responder`;
/// the outcome and whether the key was stored.
async fn ask(
    cid: EncryptionCid,
    reply: crate::FetchEncryptionKeyReply,
    responder: &str,
) -> (crate::Result<()>, bool) {
    let store: Arc<dyn crate::KeyStore> = Arc::new(MemoryKeyStore::new());
    let kms = DefraKms::new(
        Arc::clone(&store),
        vec![Arc::new(FakeTransport::new(Ok((reply, responder.into()))))],
        Arc::new(AllowAll),
        any_doc_resolver(),
        node_did(),
    );
    kms.set_ephemeral_for_test(RequestKey::from_seed(&REQUESTER_SEED));
    let result = kms
        .get_keys(&RequestContext::anonymous(), &[cid])
        .await
        .unwrap()
        .wait_all()
        .await
        .map(drop);
    (result, store.get(&cid).await.unwrap().is_some())
}

#[test]
fn a_hybrid_reply_releases_the_key() {
    workers::block_on(async {
        let (cid, reply) = hybrid_reply().await;
        let (result, stored) = ask(cid, reply, "peer").await;
        assert!(result.is_ok(), "{result:?}");
        assert!(stored);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.version")]
fn a_version_1_reply_or_block_is_refused_and_nothing_is_stored() {
    workers::block_on(async {
        // A version 1 reply carried the responder's 32-byte X25519 key.
        let (cid, mut reply) = hybrid_reply().await;
        reply.ephemeral_public_key = vec![9; 32];
        let (result, stored) = ask(cid, reply, "peer").await;
        assert!(
            matches!(result, Err(crate::Error::UnsupportedEnvelope)),
            "{result:?}"
        );
        assert!(!stored);

        let (cid, mut reply) = hybrid_reply().await;
        reply.blocks[0][0] = 1;
        let (result, stored) = ask(cid, reply, "peer").await;
        assert!(
            matches!(result, Err(crate::Error::UnsupportedEnvelope)),
            "{result:?}"
        );
        assert!(!stored);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.both_keys")]
fn a_tampered_or_misattributed_reply_stores_nothing() {
    workers::block_on(async {
        type Tamper = fn(&mut crate::FetchEncryptionKeyReply);
        let tampers: [Tamper; 4] = [
            |reply| {
                let last = reply.blocks[0].len() - 1;
                reply.blocks[0][last] ^= 1;
            },
            |reply| reply.blocks[0][20] ^= 1,
            |reply| reply.ephemeral_public_key[5] ^= 1,
            |reply| reply.ephemeral_public_key[1120] ^= 1,
        ];
        for tamper in tampers {
            let (cid, mut reply) = hybrid_reply().await;
            tamper(&mut reply);
            let (result, stored) = ask(cid, reply, "peer").await;
            assert!(matches!(result, Err(crate::Error::Crypto(_))), "{result:?}");
            assert!(!stored);
        }
        let (cid, reply) = hybrid_reply().await;
        let (result, stored) = ask(cid, reply, "another-peer").await;
        assert!(matches!(result, Err(crate::Error::Crypto(_))), "{result:?}");
        assert!(!stored);
    })
    .unwrap()
}
