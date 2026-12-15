//! A collection starts on the revision it names, or the current one.

use integration_test::actions::GetDACPolicyRevisions;
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::super::policy_store::common::{add, grown, publish, CLIENTS, FIRST};
use super::common::{collection, define};

fn run(actions: Vec<super::common::Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn revision(name: &str, expected: serde_json::Value) -> super::common::Action {
    collection(
        "db",
        name,
        json!({ "collections": [m::object(json!({ "Policy": m::object(json!({ "Revision": expected })) }))] }),
        None,
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.start_revision")]
fn a_collection_starts_on_the_current_revision_or_the_one_it_names() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend([
        publish("p", None, &grown(), 1, Ok(m::nonempty()), Some("second")),
        define("db", None, r#"type Users @policy(id: "{p}", resource: "doc") { name: String }"#, &["p"], None),
        revision("Users", m::r("second")),
        define(
            "db",
            None,
            r#"type Books @policy(id: "{p}", resource: "doc", revision: "{p_genesis}") { name: String }"#,
            &["p", "p_genesis"],
            Some("but this node's collections of the policy are on revision"),
        ),
        define(
            "db",
            None,
            r#"type Books @policy(id: "{p}", resource: "doc", revision: "{second}") { name: String }"#,
            &["p", "second"],
            None,
        ),
        revision("Books", m::r("second")),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.start_revision")]
fn a_revision_the_node_does_not_hold_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    actions.extend(add(&FIRST.replace("name: shared", "name: other"), "q", 1));
    actions.extend([
        define(
            "db",
            None,
            r#"type Users @policy(id: "{p}", resource: "doc", revision: "{q_genesis}") { name: String }"#,
            &["p", "q_genesis"],
            Some("which this node does not hold"),
        ),
        define(
            "db",
            None,
            r#"type Users @policy(id: "{p}", resource: "doc", revision: "not a cid") { name: String }"#,
            &["p"],
            Some("invalid policy revision 'not a cid' of collection Users"),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.start_revision")]
fn a_revision_that_lost_a_fork_is_refused() {
    let mut actions = add(FIRST, "p", 1);
    let other = grown()
        .replace("name: reader", "name: viewer")
        .replace("+ reader", "+ viewer");
    actions.extend([
        publish("p", Some("p_genesis"), &grown(), 1, Ok(m::nonempty()), Some("a")),
        publish("p", Some("p_genesis"), &other, 1, Ok(m::nonempty()), Some("b")),
        GetDACPolicyRevisions {
            policy_id: Text::reference("p"),
            expected_data: m::nonempty(),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("void", "/revisions/2/CID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        define(
            "db",
            None,
            r#"type Users @policy(id: "{p}", resource: "doc", revision: "{void}") { name: String }"#,
            &["p", "void"],
            Some("which lost a fork"),
        ),
    ]);
    run(actions);
}
