//! Pinc peer authentication uses hybrid Ed25519 + ML-DSA-65 identities.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, NewNode, PeerInfo, Restart, WaitForPeersEvents,
    WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use p2p::message::{Message, PushLogRequest};
use p2p::transport::PeerId;
use pinc_crypto::{IdentityAlg, Keypair};
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_hybrid_peer_with_one_invalid_signature_half_is_refused() {
    let (peer, request) = hybrid_signed_request();
    defra_pinc::verify_signed_sender_for_testing(&peer, &mut request.clone()).unwrap();
    for half in [0, IdentityAlg::Hybrid.signature_len() - 1] {
        let mut tampered = request.clone();
        tampered.signature.as_mut().unwrap()[half] ^= 1;
        assert!(matches!(
            defra_pinc::verify_signed_sender_for_testing(&peer, &mut tampered),
            Err(defra_pinc::Error::P2p(p2p::Error::InvalidSignature))
        ));
    }
}

fn hybrid_signed_request() -> (PeerId, PushLogRequest) {
    let key = Keypair::from_seed(IdentityAlg::Hybrid, &[7; 64]).unwrap();
    let node = key.node_id();
    let peer = PeerId::new(format!("04.{}", hex::encode(node.bytes)));
    let mut public_key = vec![0; IdentityAlg::Hybrid.public_key_len()];
    let public_key_len = key.public_key(&mut public_key).unwrap();
    public_key.truncate(public_key_len);
    let mut request = PushLogRequest::new(
        "doc".into(),
        bytes::Bytes::from_static(&[1, 2, 3]),
        "collection".into(),
        "creator".into(),
        bytes::Bytes::from_static(b"block"),
    );
    request.set_message_id("1".into());
    request.set_version(p2p::MESSAGE_VERSION.to_string());
    request.set_sender_id(peer.as_str().to_owned());
    request.set_pubkey(public_key);
    request.set_signature(None);
    let signed_bytes = defra_core::cbor::to_vec(&request).unwrap();
    let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
    let signature_len = key.sign(&signed_bytes, &mut signature).unwrap();
    signature.truncate(signature_len);
    request.set_signature(Some(signature));
    (peer, request)
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn two_hybrid_identity_peers_replicate() {
    let mut case = TestCase::from_actions(vec![
        NewNode {
            network: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"
                type Users {
                    Name: String
                }
            "#
            .into(),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"
                type Users {
                    Name: String
                }
            "#
            .into(),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::hybrid_pinc_address()] }),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: Common {
                node: Some("db0".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "Name": "Alice" })),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("head", "/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            common: Common {
                node: Some("db1".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_restart_keeps_the_hybrid_peer_id() {
    let on_db0 = || Common {
        node: Some("db0".into()),
        ..Default::default()
    };
    let mut case = TestCase::from_actions(vec![
        NewNode {
            network: true,
            database_dir: Some(String::new()),
            common: on_db0(),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            id_only: true,
            expected_data: json!({ "peerID": m::unique("hybrid_peer") }),
            common: on_db0(),
            ..Default::default()
        }
        .into(),
        Restart {
            common: on_db0(),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            id_only: true,
            expected_data: json!({ "peerID": m::same("hybrid_peer") }),
            common: on_db0(),
            ..Default::default()
        }
        .into(),
    ]);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}
