use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use identity::IdentityKeyType;
use integration_test::actions::shared::KeyType;
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDACPolicy, AddDoc, ConnectPeers, NewNode,
    VerifyBlockSignature, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;
use testo::prelude::Multiplier;

const POLICY: &str = r#"
name: test
description: an owner can read their documents
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

const CREATE: &str = r#"mutation { add_Users(input: {name: "secret"}) { _docID name } }"#;
const READ: &str = "query { Users { name } }";

fn setup(actions: &[ActionInstance<Actions>]) -> State {
    testo::action::execute(State::default(), &ClientType::RustHttp.apply(actions))
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn hybrid_seeds() -> [u8; 64] {
    let mut seeds = [0u8; 64];
    seeds[..32].fill(43);
    seeds[32..].fill(67);
    seeds
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_block_signature")]
fn hybrid_signed_genesis_replicates_and_verifies() {
    defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

    let state = setup(&[
        NewNode {
            enable_signing: true,
            key_type: Some(KeyType::Ed25519MlDsa65),
            node_identity_seed: Some(51),
            network: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            enable_signing: true,
            key_type: Some(KeyType::Ed25519MlDsa65),
            node_identity_seed: Some(52),
            network: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Users".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "secret" })),
            common: Common {
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        VerifyBlockSignature {
            cid: Text::reference("head"),
            signer_node: Some("db0".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);

    let (public_key, key_type) = state.signer_of("db0").expect("the signing key");
    assert_eq!(key_type, KeyType::Ed25519MlDsa65);
    let doc_id = state.captures["doc"].as_str().unwrap().to_owned();
    let expected_public_key = public_key.clone();
    let signature = state
        .http_on("db1", move |client| async move {
            let query = format!(
                r#"query {{ _commits(docID: "{doc_id}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ signature {{ type identity value }} }} }}"#
            );
            let response = client.graphql(&query, None, None, None).await.unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            response.data.unwrap()["_commits"][0]["signature"].clone()
        })
        .unwrap();

    assert_eq!(signature["type"], "EdDSA-MLDSA65");
    assert_eq!(signature["identity"], expected_public_key);
    assert_eq!(
        hex::decode(signature["identity"].as_str().unwrap())
            .unwrap()
            .len(),
        1984
    );
    let value = STANDARD
        .decode(signature["value"].as_str().unwrap())
        .unwrap();
    assert_eq!(value.len(), 3373);
}

#[test]
#[mantra_macros::req_test("defra.acp.hybrid_identity")]
fn hybrid_bearer_authenticates_over_http() {
    let state = setup(&[
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            ..Default::default()
        }
        .into(),
    ]);

    let url = state.url_on("db").unwrap();
    let audience = url.split_once("://").unwrap().1.to_owned();
    let identity =
        identity::RawIdentity::from_bytes(crypto::KeyType::Ed25519MlDsa65, &hybrid_seeds())
            .unwrap();
    let token =
        identity::new_token(&identity, Duration::from_secs(60), Some(audience), None).unwrap();
    let token = String::from_utf8(token).unwrap();
    let parsed = identity::from_token(token.as_bytes()).unwrap();
    assert_eq!(parsed.key_type(), IdentityKeyType::Ed25519MlDsa65);

    let valid = state
        .http_bearer("db", token.clone(), |client| async move {
            let created = client.graphql(CREATE, None, None, None).await.unwrap();
            assert!(created.errors.is_empty(), "{:?}", created.errors);
            let read = client.graphql(READ, None, None, None).await.unwrap();
            assert!(read.errors.is_empty(), "{:?}", read.errors);
            read.data.unwrap()
        })
        .unwrap();
    assert_eq!(valid, json!({ "Users": [{ "name": "secret" }] }));
    let other = state
        .http_as("db", Some(2), |client| async move {
            let read = client.graphql(READ, None, None, None).await.unwrap();
            assert!(read.errors.is_empty(), "{:?}", read.errors);
            read.data.unwrap()
        })
        .unwrap();
    assert_eq!(other, json!({ "Users": [] }));

    let (input, signature) = token.rsplit_once('.').unwrap();
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
    assert_eq!(signature.len(), 3373);
    let edge = edge::on_demand().unwrap().clone();
    for at in [0, 64] {
        let mut tampered = signature.clone();
        tampered[at] ^= 0xff;
        let tampered = format!("{input}.{}", URL_SAFE_NO_PAD.encode(tampered));
        let target = format!("{url}/api/v0/graphql");
        let client_edge = edge.clone();
        let response = state
            .block_on(edge.clone().spawn(async move {
                let response = net::http::Client::new(client_edge)
                    .post(target)
                    .bearer_auth(tampered)
                    .json(&json!({ "query": READ }))
                    .send()
                    .await
                    .unwrap();
                (
                    response.status().as_u16(),
                    response.json::<Value>().await.unwrap(),
                )
            }))
            .unwrap();
        assert_eq!(response.0, 403, "signature byte {at}");
        assert_eq!(response.1["error"], "invalid auth token");
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_block_signature")]
fn hybrid_block_signatures_with_a_bad_half_or_length_are_refused() {
    use crypto::keys::hybrid::Ed25519MlDsa65PrivateKey;
    use crypto::keys::PrivateKey as _;
    use db::block::verify::verified_signature_signer_did;
    use defra_core::block::{
        Block, CrdtDelta, LwwDeltaPayload, Signature, SignatureHeader, SignatureType,
    };

    let block = Block {
        delta: CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "name".into(),
            collection_version_id: "v1".into(),
            priority: 1,
            data: b"secret".to_vec(),
        }),
        heads: None,
        links: None,
        encryption: None,
        signature: None,
        no_owner: false,
    };
    let private_key = Ed25519MlDsa65PrivateKey::from_bytes(&hybrid_seeds()).unwrap();
    let public_key = private_key.public_key();
    let signature = Signature::new(
        SignatureHeader::new(
            SignatureType::Ed25519MlDsa65,
            hex::encode(public_key.raw()).into_bytes(),
        ),
        private_key.sign(&block.to_dag_cbor().unwrap()).unwrap(),
    );
    assert_eq!(
        verified_signature_signer_did(&block, &signature).unwrap(),
        public_key.did().unwrap()
    );

    for (half, at) in [("Ed25519", 0), ("ML-DSA-65", 64)] {
        let mut tampered = signature.clone();
        tampered.value[at] ^= 0xff;
        assert!(
            verified_signature_signer_did(&block, &tampered).is_err(),
            "a signature with an invalid {half} half was accepted"
        );
    }

    let mut truncated = signature.clone();
    truncated.value.pop();
    assert!(verified_signature_signer_did(&block, &truncated).is_err());
}
