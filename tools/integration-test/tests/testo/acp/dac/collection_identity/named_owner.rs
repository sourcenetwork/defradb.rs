//! A collection's genesis states its owner: two nodes that define the same
//! schema naming a developer whose key neither holds define one collection.

use integration_test::actions::{NewNode, SignedDACPolicy};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::super::policy_store::common::FIRST;
use super::common::{collection, define, Action};

/// The developer: no node holds this key.
const DEVELOPER: u64 = 5;

fn node(name: &str) -> Action {
    NewNode {
        common: Common {
            node: Some(name.into()),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn users(owner: &str) -> String {
    format!(
        r#"type Users @policy(id: "{{p}}", resource: "doc", owner: "{owner}") {{ name: String }}"#
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.owner")]
fn the_same_schema_naming_the_same_owner_is_one_collection_on_two_nodes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            node("db0"),
            node("db1"),
            SignedDACPolicy {
                policy: FIRST.into(),
                expected_data: json!({
                    "PolicyID": m::nonempty_string(),
                    "CID": m::cid(),
                    "Owner": did(DEVELOPER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                }),
                common: Common {
                    node: Some("db0".into()),
                    identity_seed: Some(DEVELOPER),
                    capture: captures([("p", "/PolicyID"), ("record", "/Record")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            SignedDACPolicy {
                record: Some(Text::reference("record")),
                expected_data: json!({
                    "PolicyID": m::r("p"),
                    "CID": m::cid(),
                    "Owner": did(DEVELOPER),
                    "State": "current",
                    "Record": m::r("record"),
                }),
                common: Common {
                    node: Some("db1".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            define("db0", Some(2), &users(&did(DEVELOPER)), &["p"], None),
            collection(
                "db0",
                "Users",
                json!({ "collections": [m::object(json!({
                    "Policy": {
                        "ID": m::r("p"),
                        "ResourceName": "doc",
                        "Revision": m::cid(),
                        "Owner": did(DEVELOPER),
                    },
                }))] }),
                Some(("c", "/collections/0/CollectionID")),
            ),
            define("db1", Some(3), &users(&did(DEVELOPER)), &["p"], None),
            collection(
                "db1",
                "Users",
                json!({ "collections": [m::object(json!({ "CollectionID": m::r("c") }))] }),
                None,
            ),
            define(
                "db1",
                Some(3),
                r#"type Others @policy(id: "{p}", resource: "doc", owner: "nobody") { name: String }"#,
                &["p"],
                Some("invalid owner 'nobody' of collection Others"),
            ),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
