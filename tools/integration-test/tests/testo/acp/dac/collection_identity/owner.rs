//! The collection ID of a collection with a policy commits to its owner, its
//! policy and its nonce.

use integration_test::actions::AddDACPolicy;
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::super::policy_store::common::FIRST;
use super::common::{collection, define, signing_node, Action};

const USERS: &str = r#"type Users @policy(id: "{p}", resource: "doc") { name: String }"#;

/// Identity 1 adds the policy on `node`: the first add captures its ID as
/// `p`, and every other gets the same ID, the same owner signing the same
/// genesis.
fn policy_on(node: &str) -> Action {
    let first = node == "db0";
    AddDACPolicy {
        policy: FIRST.into(),
        expected_data: if first {
            json!({ "policyID": m::nonempty_string() })
        } else {
            json!({ "policyID": m::r("p") })
        },
        common: Common {
            node: Some(node.into()),
            identity_seed: Some(1),
            capture: if first {
                captures([("p", "/policyID")])
            } else {
                Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.owner")]
fn the_same_schema_is_one_collection_per_owner_and_nonce() {
    let id = |node: &str, expected| {
        collection(
            node,
            "Users",
            json!({ "collections": [m::object(json!({ "CollectionID": expected }))] }),
            None,
        )
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            signing_node("db0"),
            signing_node("db1"),
            signing_node("db2"),
            signing_node("db3"),
            policy_on("db0"),
            policy_on("db1"),
            policy_on("db2"),
            policy_on("db3"),
            define("db0", Some(1), USERS, &["p"], None),
            collection(
                "db0",
                "Users",
                json!({ "collections": [m::object(json!({
                    "Policy": {
                        "ID": m::r("p"),
                        "ResourceName": "doc",
                        "Revision": m::cid(),
                        "Owner": integration_test::scenario::identity::did(1),
                    },
                }))] }),
                Some(("c", "/collections/0/CollectionID")),
            ),
            define("db1", Some(1), USERS, &["p"], None),
            id("db1", m::r("c")),
            define("db2", Some(2), USERS, &["p"], None),
            id("db2", m::not(m::r("c"))),
            define(
                "db3",
                Some(1),
                r#"type Users @policy(id: "{p}", resource: "doc", nonce: "again") { name: String }"#,
                &["p"],
                None,
            ),
            id("db3", m::not(m::r("c"))),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
