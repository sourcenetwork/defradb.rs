//! A reader scores only the passages of the documents they may read
//! (`defra.chunk.fts.access`).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, DeleteDACActorRelationship,
    Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::json;

use super::access_support::{ALICE, BOB};
use super::fts_support::{
    not_scoring, passages_matching, passages_matching_as, policy_schema, scoring,
};
use super::rank_support::{add_article, add_article_about, body_about};
use super::support::CHUNKS;

fn as_alice() -> Common {
    Common {
        identity_seed: Some(ALICE),
        ..Default::default()
    }
}

/// Alice's article about rivers under a local policy, and a public one about engines.
fn alice_secret_and_public() -> Vec<Actions> {
    vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_alice()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: policy_schema(Some("policy"), "", ""),
            ..Default::default()
        }
        .into(),
        add_article(
            json!({ "title": "secret", "body": body_about(&["rivers"]) }),
            Some(ALICE),
            Some("secret"),
        ),
        // Created with no identity, so anyone may read it.
        add_article_about("public", &["engines"], None),
    ]
}

fn both() -> Vec<serde_json::Value> {
    vec![scoring(0, "rivers", true), not_scoring(0, "engines", true)]
}

fn public() -> Vec<serde_json::Value> {
    vec![not_scoring(0, "engines", true)]
}

fn grant_bob() -> Actions {
    AddDACActorRelationship {
        collection: "Article".into(),
        doc_id: Text::reference("secret"),
        relation: "reader".into(),
        target_identity_seed: Some(BOB),
        expected_data: json!({ "existedAlready": false }),
        common: as_alice(),
        ..Default::default()
    }
    .into()
}

fn revoke_bob() -> Actions {
    DeleteDACActorRelationship {
        collection: "Article".into(),
        doc_id: Text::reference("secret"),
        relation: "reader".into(),
        target_identity_seed: Some(BOB),
        expected_data: json!({ "recordFound": true }),
        common: as_alice(),
        ..Default::default()
    }
    .into()
}

fn counted(n: u64, identity: Option<u64>) -> Actions {
    Request {
        request: format!("query {{ COUNT({CHUNKS}: {{}}) }}").into(),
        expected_data: json!({ "COUNT": n }),
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.access")]
fn a_reader_scores_only_the_passages_of_documents_they_may_read() {
    let mut actions = alice_secret_and_public();
    actions.extend([
        passages_matching_as("", "rivers", json!(both()), Some(ALICE), None),
        passages_matching_as("", "rivers", json!(public()), Some(BOB), None),
        passages_matching_as("", "rivers", json!(public()), None, None),
        counted(2, Some(ALICE)),
        counted(1, Some(BOB)),
        grant_bob(),
        passages_matching_as("", "rivers", json!(both()), Some(BOB), None),
        counted(2, Some(BOB)),
        revoke_bob(),
        passages_matching_as("", "rivers", json!(public()), Some(BOB), None),
        counted(1, Some(BOB)),
        passages_matching("", "rivers", json!(public())),
    ]);
    TestCase::from_actions(actions).execute();
}
