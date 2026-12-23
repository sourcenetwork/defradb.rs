use std::time::Duration;

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use defra_core::signing::{IdentityHold, SigningConfig, SigningKeyType};
use identity::Identity;
use integration_test::actions::shared::KeyType;
use integration_test::actions::{Actions, AddCollection, AddDACPolicy, NewNode};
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

fn bearer_post(state: &State, url: &str, token: String, query: &str) -> (u16, Value) {
    let edge = edge::on_demand().unwrap().clone();
    let url = format!("{url}/api/v0/graphql");
    let query = query.to_owned();
    state
        .block_on(edge.clone().spawn(async move {
            let response = net::http::Client::new(edge)
                .post(url)
                .bearer_auth(token)
                .json(&json!({ "query": query }))
                .send()
                .await
                .unwrap();
            (
                response.status().as_u16(),
                response.json::<Value>().await.unwrap(),
            )
        }))
        .unwrap()
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.ml_dsa_block_signature")]
fn ml_dsa_signed_genesis_verifies_over_http() {
    defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

    let state = setup(&[
        NewNode {
            enable_signing: true,
            key_type: Some(KeyType::MlDsa65),
            node_identity_seed: Some(35),
            common: on("first"),
            ..Default::default()
        }
        .into(),
        NewNode {
            enable_signing: true,
            key_type: Some(KeyType::MlDsa65),
            node_identity_seed: Some(35),
            common: on("second"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("first"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("second"),
            ..Default::default()
        }
        .into(),
    ]);

    let (public_key, _) = state.signer_of("first").expect("the signing key");
    let mut genesis = Vec::new();
    for node in ["first", "second"] {
        let public_key = public_key.clone();
        let signed_genesis = state
            .http_on(node, |client| async move {
                let created = client.graphql(CREATE, None, None, None).await.unwrap();
                assert!(created.errors.is_empty(), "{:?}", created.errors);
                let doc_id = created.data.unwrap()["add_Users"][0]["_docID"].clone();
                assert!(doc_id.is_string(), "{doc_id}");

                let commits = client
                    .graphql(
                        r#"{ _commits { cid fieldName signature { type identity value } } }"#,
                        None,
                        None,
                        None,
                    )
                    .await
                    .unwrap();
                assert!(commits.errors.is_empty(), "{:?}", commits.errors);
                let data = commits.data.unwrap();
                let root = data["_commits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|commit| commit["fieldName"] == "_C")
                    .expect("the genesis composite");
                let signature = &root["signature"];
                assert_eq!(signature["type"], "ML-DSA-65");
                assert_eq!(signature["identity"], public_key);
                let value = STANDARD
                    .decode(signature["value"].as_str().unwrap())
                    .unwrap();
                assert_eq!(value.len(), 3309);
                let detached = defra_core::block::Signature::new(
                    defra_core::block::SignatureHeader::new(
                        defra_core::block::SignatureType::MlDsa65,
                        public_key.as_bytes().to_vec(),
                    ),
                    value,
                );
                let bytes = detached.to_dag_cbor().unwrap();
                assert_eq!(bytes.len(), 7258);
                let cid = root["cid"].as_str().unwrap();
                client
                    .block_verify_signature(cid, &public_key, Some("mldsa65"))
                    .await
                    .unwrap();
                (doc_id, cid.to_owned(), bytes)
            })
            .unwrap();
        genesis.push(signed_genesis);
    }
    assert_eq!(genesis[0], genesis[1]);
}

#[test]
#[mantra_macros::req_test("defra.acp.ml_dsa_identity")]
#[mantra_macros::req_test("defra.auth.ml_dsa_key_reference")]
fn ml_dsa_bearer_authenticates_over_http() {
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
    let identity = identity::RawIdentity::from_bytes(crypto::KeyType::MlDsa65, &[43; 32]).unwrap();
    let did = identity.did().unwrap();
    let _identity_hold = IdentityHold::new(
        did.as_str(),
        SigningConfig {
            key_type: SigningKeyType::MlDsa65,
            private_key_bytes: identity.private_key_bytes(),
            public_key_bytes: identity.public_key_bytes(),
            public_key_hex: identity.pub_key().to_hex_string(),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
    let legacy = identity::new_token_with_format(
        &identity,
        Duration::from_secs(60),
        Some(audience.clone()),
        None,
        identity::TokenFormat::FullKey,
    )
    .unwrap();
    let legacy = String::from_utf8(legacy).unwrap();
    let legacy_authorization_size = "Bearer ".len() + legacy.len();
    assert!(
        legacy_authorization_size > 8 * 1024,
        "the legacy ML-DSA-65 Authorization header is {legacy_authorization_size} bytes"
    );
    let token =
        identity::new_token(&identity, Duration::from_secs(60), Some(audience), None).unwrap();
    let token = String::from_utf8(token).unwrap();
    let authorization_size = "Bearer ".len() + token.len();
    assert!(
        authorization_size <= 5 * 1024,
        "ML-DSA-65 Authorization header is {authorization_size} bytes; legacy was {legacy_authorization_size} bytes"
    );
    let parts: Vec<&str> = token.split('.').collect();
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(header["ver"], 2);
    assert_eq!(
        header["kid"],
        identity::key_reference(identity.identity_key_type(), identity.pub_key().raw())
    );
    assert!(claims.get("sub").is_none());
    assert!(claims.get("iss").is_none());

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

    let legacy_read = state
        .http_bearer("db", legacy, |client| async move {
            let read = client.graphql(READ, None, None, None).await.unwrap();
            assert!(read.errors.is_empty(), "{:?}", read.errors);
            read.data.unwrap()
        })
        .unwrap();
    assert_eq!(legacy_read, json!({ "Users": [{ "name": "secret" }] }));

    let mut unknown_header: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    unknown_header["kid"] = serde_json::json!(format!("sha256:{}", "A".repeat(43)));
    let unknown_header = URL_SAFE_NO_PAD.encode(serde_json::to_string(&unknown_header).unwrap());
    let unknown = format!("{unknown_header}.{}.{}", parts[1], parts[2]);
    let refused = bearer_post(&state, &url, unknown, READ);
    assert_eq!(refused.0, 403);
    assert_eq!(refused.1["error"], "invalid auth token");

    let (input, signature) = token.rsplit_once('.').unwrap();
    let first = if signature.starts_with('A') { 'B' } else { 'A' };
    let tampered = format!("{input}.{first}{}", &signature[1..]);
    let refused = bearer_post(&state, &url, tampered, READ);
    assert_eq!(refused.0, 403);
    assert_eq!(refused.1["error"], "invalid auth token");
}
