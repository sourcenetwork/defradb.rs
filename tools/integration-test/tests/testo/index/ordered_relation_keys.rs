//! An ordered relation key is the ID on the document, not the joined object.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{
    AddCollection, AddDoc, ListIndexes, NewIndex, Request, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const UNIQUE: &str = "can not index a doc's field(s) that violates unique index";

fn collections() -> AddCollection {
    AddCollection {
        sdl: "type User { name: String posts: [Post] } type Post { title: String author: User }"
            .into(),
        ..Default::default()
    }
}

fn user(name: &str) -> AddDoc {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn post(title: &str, author: Option<&str>) -> AddDoc {
    let mut doc = json!({"title": title});
    if let Some(author) = author {
        doc["_authorID"] = m::r(author);
    }
    AddDoc {
        collection: "Post".into(),
        doc_map: Some(doc),
        ..Default::default()
    }
}

fn index(name: &str, fields: &[(&str, bool)]) -> NewIndex {
    NewIndex {
        collection: "Post".into(),
        index: IndexSpec {
            name: name.into(),
            unique: true,
            fields: fields
                .iter()
                .map(|(name, descending)| IndexField {
                    name: (*name).into(),
                    descending: *descending,
                })
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn description(name: &str, descending: bool) -> Value {
    m::object(json!({"Name": name, "Unique": true,
        "Fields": [{"Name": "_authorID", "Descending": descending}]}))
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn a_unique_author_rejects_a_second_post_but_allows_missing_authors() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collections().into(),
            user("alice").into(),
            user("bob").into(),
            post("A", Some("alice")).into(),
            NewIndex {
                expected_data: description("Post__authorID_ASC", false),
                ..index("", &[("author", false)])
            }
            .into(),
            AddDoc {
                expected_error: Some(UNIQUE.into()),
                ..post("again", Some("alice"))
            }
            .into(),
            post("B", Some("bob")).into(),
            post("C", None).into(),
            post("D", None).into(),
            ListIndexes {
                collection: "Post".into(),
                expected_data: json!({"indexes": [m::object(json!({
                    "Description": description("Post__authorID_ASC", false),
                    "Execution": m::object(json!({"Status": 3}))
                }))]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Post(order: {title: ASC}) { title author { name } } }".into(),
                expected_data: json!({"Post": [
                    {"title": "A", "author": {"name": "alice"}},
                    {"title": "B", "author": {"name": "bob"}},
                    {"title": "C", "author": null}, {"title": "D", "author": null}
                ]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn an_explicit_foreign_key_and_the_object_are_one_definition() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collections().into(),
            user("alice").into(),
            NewIndex {
                expected_data: description("Post__authorID_ASC", false),
                ..index("", &[("_authorID", false)])
            }
            .into(),
            post("A", Some("alice")).into(),
            AddDoc {
                expected_error: Some(UNIQUE.into()),
                ..post("B", Some("alice"))
            }
            .into(),
            NewIndex {
                expected_error: Some(
                    "index with the same definition already exists. Name: Post__authorID_ASC"
                        .into(),
                ),
                ..index("copy", &[("author", false)])
            }
            .into(),
            ListIndexes {
                collection: "Post".into(),
                expected_data: json!({"indexes": [m::object(json!({
                    "Description": description("Post__authorID_ASC", false)
                }))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn duplicate_authors_fail_both_unique_builds() {
    let failed = |name, descending| {
        m::object(json!({
            "Description": description(name, descending),
            "Execution": m::object(json!({"Status": 2, "Action": 3,
                "Reason": m::substring("can not index")}))
        }))
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collections().into(),
            user("alice").into(),
            post("A", Some("alice")).into(),
            post("B", Some("alice")).into(),
            index("by_object", &[("author", false)]).into(),
            index("by_id", &[("_authorID", true)]).into(),
            ListIndexes {
                collection: "Post".into(),
                expected_data: json!({"indexes": m::unordered(json!([
                    failed("by_object", false), failed("by_id", true)
                ]))}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Post(order: {title: ASC}) { title } }".into(),
                expected_data: json!({"Post": [{"title": "A"}, {"title": "B"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn a_transaction_resolves_each_composite_column_before_comparison() {
    let expected = m::object(json!({"Name": "by_title", "Unique": true,
        "Fields": [{"Name": "title", "Descending": false},
                   {"Name": "_authorID", "Descending": true}]}));
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collections().into(),
            TxnBegin::default().into(),
            NewIndex {
                txn: Some(0),
                expected_data: expected.clone(),
                ..index("by_title", &[("title", false), ("author", true)])
            }
            .into(),
            NewIndex {
                txn: Some(0),
                expected_error: Some(
                    "index with the same definition already exists. Name: by_title".into(),
                ),
                ..index("copy", &[("title", false), ("_authorID", true)])
            }
            .into(),
            TxnCommit::default().into(),
            ListIndexes {
                collection: "Post".into(),
                expected_data: json!({"indexes": [m::object(json!({"Description": expected}))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.create-duplicate")]
fn a_taken_name_precedes_a_missing_column() {
    let by_name = |field, txn| NewIndex {
        collection: "User".into(),
        txn,
        ..index("by_name", &[(field, false)])
    };
    let conflict = |txn| NewIndex {
        expected_error: Some("index with name already exists. Name: by_name".into()),
        ..by_name("missing_field", txn)
    };
    TestCase::from_actions(vec![
        collections().into(),
        TxnBegin::default().into(),
        by_name("name", Some(0)).into(),
        conflict(Some(0)).into(),
        TxnCommit::default().into(),
        conflict(None).into(),
        ListIndexes {
            collection: "User".into(),
            expected_data: json!({"indexes": [m::object(json!({"Description":
                m::object(json!({"Name":"by_name", "Fields":[{"Name":"name","Descending":false}]}))
            }))]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.definition.ordered-relation")]
fn reverse_and_missing_keys_leave_no_index() {
    let reverse = |field: &str| NewIndex {
        collection: "User".into(),
        expected_error: Some(format!(
            "cannot index relation without a stored ID. Field: {field}"
        )),
        ..index("reverse", &[(field, false)])
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String posts: [Post] profile: Profile }
                      type Post { title: String author: User }
                      type Profile { note: String owner: User @primary }"
                    .into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                expected_error: Some("the given field does not exist. Name: _postsID".into()),
                ..reverse("posts")
            }
            .into(),
            TxnBegin::default().into(),
            NewIndex {
                txn: Some(0),
                collection: "User".into(),
                expected_error: Some(
                    "making a new index on a non-existing property. Field: _postsID".into(),
                ),
                ..index("missing", &[("_postsID", false)])
            }
            .into(),
            NewIndex {
                txn: Some(0),
                ..reverse("_profileID")
            }
            .into(),
            TxnCommit::default().into(),
            reverse("profile").into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({"indexes": m::unordered(json!([]))}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
