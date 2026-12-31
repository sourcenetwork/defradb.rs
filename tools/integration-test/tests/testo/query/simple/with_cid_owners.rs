//! A collection CID read restricts the owners of each block, not the order of the result.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn add(name: &str, age: i64) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "Name": name, "Age": age })),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn users() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type Users { Name: String Age: Int } type Other { Name: String }".into(),
            ..Default::default()
        }
        .into(),
        add("John", 21),
        add("Chris", 21),
        Request {
            request: "query { Users(order: {Name: ASC}) { _version { cid } } }".into(),
            common: Common {
                capture: captures([
                    ("chrisCID", "/data/Users/0/_version/0/cid"),
                    ("johnCID", "/data/Users/1/_version/0/cid"),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn ids(names: &[&str]) -> Text {
    let mut parts = vec![Text::from(", docID: [")];
    for (i, name) in names.iter().enumerate() {
        parts.push(Text::from(if i == 0 { "\"" } else { ", \"" }));
        parts.push(Text::reference(name));
        parts.push(Text::from("\""));
    }
    parts.push(Text::from("]"));
    Text::concat(parts)
}

#[test]
#[mantra_macros::req_test("go.query.simple.cid.doc-id-match")]
fn a_document_cid_matches_any_listed_owner_once() {
    let mut actions = users();
    for (restriction, matches) in [
        (ids(&["John", "Chris"]), true),
        (ids(&["Chris", "John"]), true),
        (ids(&["Chris", "Chris"]), true),
        (ids(&["John"]), false),
        (ids(&[]), false),
        (Text::default(), true),
    ] {
        actions.push(
            Request {
                request: Text::concat([
                    Text::from(r#"query { Users(cid: ""#),
                    Text::reference("chrisCID"),
                    Text::from("\""),
                    restriction,
                    Text::from(") { _docID Name _version { cid fieldName } } }"),
                ]),
                expected_data: if matches {
                    json!({ "Users": [{ "_docID": m::r("Chris"), "Name": "Chris",
                    "_version": [{ "cid": m::r("chrisCID"), "fieldName": "_C" }] }] })
                } else {
                    json!({ "Users": [] })
                },
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.cid.doc-id-match")]
fn each_cid_uses_the_whole_list_in_a_transaction() {
    let mut actions = users();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            request: Text::concat([
                Text::from(r#"query { Users(cid: [""#),
                Text::reference("chrisCID"),
                Text::from(r#"", ""#),
                Text::reference("johnCID"),
                Text::from(r#"", ""#),
                Text::reference("chrisCID"),
                Text::from(r#""]"#),
                ids(&["John", "Chris"]),
                Text::from(") { Name } }"),
            ]),
            expected_data: json!({ "Users": m::unordered(json!([{ "Name": "Chris" }, { "Name": "John" }])) }),
            ..Default::default()
        }
        .into(),
        TxnCommit { txn: 0, ..Default::default() }.into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn selected_owners(chris_age: i64) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { Users(cid: ""#),
            Text::reference("shared"),
            Text::from("\""),
            ids(&["Chris", "John", "Chris"]),
            Text::from(") { _docID Age } }"),
        ]),
        expected_data: json!({ "Users": m::unordered(json!([
            { "_docID": m::r("John"), "Age": 21 },
            { "_docID": m::r("Chris"), "Age": chris_age },
        ])) }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("go.query.simple.cid.doc-id-match")]
fn a_shared_field_cid_returns_only_listed_owners() {
    let mut actions = users();
    actions.extend([
        add("Fred", 21),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("John"),
                Text::from(r#"", filter: {fieldName: {_eq: "Age"}}) { cid } }"#),
            ]),
            common: Common {
                capture: captures([("shared", "/data/_commits/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        selected_owners(21),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.cid.branchable")]
fn a_collection_cid_keeps_each_listed_document_once() {
    let actions = vec![
        AddCollection {
            sdl: "type Users @branchable { Name: String Age: Int }".into(),
            ..Default::default()
        }
        .into(),
        // Go cannot replay a collection snapshot containing a shared field
        // block, even without a docID restriction. Test that block separately.
        add("John", 21),
        add("Chris", 22),
        add("Fred", 23),
        Request {
            request: "query { _commits(filter: {fieldName: {_eq: null}}, order: {height: DESC}, limit: 1) { cid } }".into(),
            common: Common {
                capture: captures([("shared", "/data/_commits/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        selected_owners(22),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.cid.errors")]
fn listed_owners_do_not_admit_foreign_or_missing_blocks() {
    let mut actions = users();
    actions.extend([
        Request {
            request: Text::concat([
                Text::from(r#"query { Other(cid: ""#),
                Text::reference("chrisCID"),
                Text::from("\""),
                ids(&["John", "Chris"]),
                Text::from(") { Name } }"),
            ]),
            expected_data: json!({ "Other": [] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { Users(cid: "bafyreiajq6jmyblg2b6vupjdapzkaodbt7kkwqp4fijekdvydnyxvr4y7q""#),
                ids(&["John", "Chris"]),
                Text::from(") { Name } }"),
            ]),
            expected_error: Some("failed to get block in blockstore: ipld: could not find".into()),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
