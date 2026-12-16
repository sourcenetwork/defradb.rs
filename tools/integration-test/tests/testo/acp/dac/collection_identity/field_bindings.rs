//! The collection ID of a collection with a policy commits to its fields'
//! `@policy(relation:)` bindings and their `@immutable`, governed or not.

use integration_test::actions::AddDACPolicy;
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::super::create_gate::common::LIBRARY;
use super::common::{collection, define, signing_node, Action};

const BOUND: &str = r#"
    type Book @policy(id: "{p}", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
    type Author @policy(id: "{p}", resource: "author") {
        name: String
    }
"#;

/// Identity 1 adds the library on `node`: the first add captures its ID as
/// `p`, and every other gets the same ID, the same owner signing the same
/// genesis.
fn library_on(node: &str) -> Action {
    let first = node == "db0";
    AddDACPolicy {
        policy: LIBRARY.into(),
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

/// The ID of `Book` on `node`, matched against `expected`, captured as
/// `capture` when one is given.
fn book_id(node: &str, expected: serde_json::Value, capture: Option<&str>) -> Action {
    collection(
        node,
        "Book",
        json!({ "collections": [m::object(json!({ "CollectionID": expected }))] }),
        capture.map(|name| (name, "/collections/0/CollectionID")),
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.collection_identity.field_bindings")]
fn a_binding_and_its_immutability_enter_the_collection_id() {
    let unbound = BOUND.replace(r#" @policy(relation: "author")"#, "");
    let mutable = BOUND.replace(r#" @immutable @policy(relation: "author")"#, "");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            signing_node("db0"),
            signing_node("db1"),
            signing_node("db2"),
            signing_node("db3"),
            library_on("db0"),
            library_on("db1"),
            library_on("db2"),
            library_on("db3"),
            define("db0", Some(1), BOUND, &["p"], None),
            book_id("db0", m::cid(), Some("bound")),
            define("db1", Some(1), BOUND, &["p"], None),
            book_id("db1", m::r("bound"), None),
            define("db2", Some(1), &unbound, &["p"], None),
            book_id("db2", m::not(m::r("bound")), Some("immutable")),
            define("db3", Some(1), &mutable, &["p"], None),
            book_id(
                "db3",
                m::all(json!([m::not(m::r("bound")), m::not(m::r("immutable"))])),
                None,
            ),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
