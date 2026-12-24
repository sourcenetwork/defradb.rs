//! A node checks the bearer token on every HTTP request: a valid one acts as
//! its signer, no token acts as no one, and a refused one runs nothing and
//! answers 403 with Go's reason.

use identity::Identity as _;
use integration_test::actions::{AddCollection, AddDACPolicy, HttpAuth, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// The clients that send a token over a socket.
const TOKEN_CLIENTS: &[ClientType] = &[ClientType::RustHttp, ClientType::Cli, ClientType::GoHttp];

const OWNER_ONLY_POLICY: &str = r#"
name: owner only
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
"#;

const ADD_USER: &str = r#"mutation { add_Users(input: { name: "Ada" }) { name } }"#;

fn signed_by_owner() -> Common {
    Common {
        identity_seed: Some(1),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.auth.accepted")]
#[mantra_macros::req_test("defra.auth.anonymous")]
fn a_valid_token_acts_as_its_signer_and_no_token_as_no_one() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddDACPolicy {
                policy: OWNER_ONLY_POLICY.into(),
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
            HttpAuth {
                request: ADD_USER.into(),
                expected_data: json!({
                    "status": 200,
                    "data": { "add_Users": [{ "name": "Ada" }] },
                    "errors": Value::Null,
                }),
                common: signed_by_owner(),
                ..Default::default()
            }
            .into(),
            HttpAuth {
                request: "query { Users { name } }".into(),
                expected_data: json!({
                    "status": 200,
                    "data": { "Users": [{ "name": "Ada" }] },
                    "errors": Value::Null,
                }),
                common: signed_by_owner(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TOKEN_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// Sends [`ADD_USER`] with `token`'s changes and expects a 403 with
/// `reason`, then checks nothing was written.
fn refused(id: &'static str, claims: Value, authorization: Option<&str>, reason: &str) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            HttpAuth {
                request: ADD_USER.into(),
                claims,
                authorization: authorization.map(str::to_owned),
                expected_data: json!({ "status": 403, "error": reason }),
                common: signed_by_owner(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(TOKEN_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.invalid")]
fn a_token_that_is_not_a_jwt_is_refused() {
    refused(
        integration_test::scenario_id!(),
        Value::Null,
        Some("Bearer not-a-token"),
        "invalid auth token",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.invalid")]
fn a_token_whose_signature_is_not_its_subjects_is_refused() {
    let another_key = integration_test::scenario::identity::identity(2)
        .pub_key()
        .to_hex_string();
    refused(
        integration_test::scenario_id!(),
        json!({ "sub": another_key }),
        None,
        "invalid auth token",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.expired")]
fn an_expired_token_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "exp": -600, "nbf": -900, "iat": -900 }),
        None,
        "auth token has expired",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.not_yet_valid")]
fn a_token_before_its_not_before_time_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "nbf": 600 }),
        None,
        "auth token is not yet valid",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.missing_audience")]
fn a_token_without_an_audience_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "aud": null }),
        None,
        "auth token is missing the audience claim",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.audience_mismatch")]
fn a_token_for_another_host_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "aud": ["other.example:9181"] }),
        None,
        "auth token audience does not match the request host",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.missing_key_type")]
fn a_token_without_a_key_type_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "key_type": null }),
        None,
        "auth token is missing or has an invalid key type claim",
    );
}

#[test]
#[mantra_macros::req_test("defra.auth.rejected.invalid_subject")]
fn a_token_whose_subject_is_not_a_key_is_refused() {
    refused(
        integration_test::scenario_id!(),
        json!({ "sub": "not-a-public-key" }),
        None,
        "auth token subject is not a valid public key",
    );
}
