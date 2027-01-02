//! Conditions on a `@policy` collection's function field read through a
//! relation the request does not select, and aggregates over such a relation.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddLens, LensFile,
    Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn as_identity(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn add(collection: &str, capture: &str, doc: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..as_identity(1)
        },
        ..Default::default()
    }
    .into()
}

fn read(seed: u64, request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        common: as_identity(seed),
        ..Default::default()
    }
    .into()
}

/// Ada and Grace at Penguin. Identity 2 may read Ada alone.
fn library(score_path: &std::path::Path) -> Vec<Actions> {
    vec![
        super::copy_lens("lens", "displayName", "name"),
        LensFile {
            path: score_path.to_string_lossy().into(),
            contents: Some(super::input::field_probe(b's', "{}", r#"{"score":10}"#)),
            ..Default::default()
        }.into(),
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    path: format!("file://{}", score_path.display()),
                    arguments: json!({}),
                }]),
            },
            common: Common {
                capture: captures([("score", "/lensID")]),
                ..Default::default()
            },
            ..Default::default()
        }.into(),
        AddDACPolicy {
            policy: "description: test\nname: test\nresources:\n- name: authors\n  permissions:\n  - name: read\n    expr: reader\n  - name: update\n  - name: delete\n  relations:\n  - name: reader\n    types:\n    - actor\n".into(),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_identity(1)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(
                    "type Publisher { name: String authors: [Author] } \
                     type Review { stars: Int book: Book } \
                     type Book { title: String author: Author reviews: [Review] } \
                     type Author @policy(id: \"",
                ),
                Text::reference("policy"),
                Text::from(
                    "\", resource: \"authors\") { name: String @index age: Int s: Boolean publisher: Publisher \
                     books: [Book] displayName: String @function(transform: \"",
                ),
                Text::reference("lens"),
                Text::from("\") score: Int @function(transform: \""),
                Text::reference("score"),
                Text::from("\") }"),
            ]),
            ..Default::default()
        }
        .into(),
        add("Publisher", "penguin", json!({ "name": "Penguin" })),
        add(
            "Author",
            "ada",
            json!({ "name": "Ada", "age": 41, "s": true, "_publisherID": m::r("penguin") }),
        ),
        add(
            "Author",
            "grace",
            json!({ "name": "Grace", "age": 7, "s": true, "_publisherID": m::r("penguin") }),
        ),
        add("Book", "one", json!({ "title": "One", "_authorID": m::r("ada") })),
        add("Book", "two", json!({ "title": "Two", "_authorID": m::r("grace") })),
        add("Review", "stars_five", json!({ "stars": 5, "_bookID": m::r("one") })),
        add("Review", "stars_three", json!({ "stars": 3, "_bookID": m::r("two") })),
        AddDACActorRelationship {
            collection: "Author".into(),
            doc_id: Text::reference("ada"),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
    ]
}

fn nameless() -> Actions {
    add(
        "Author",
        "nameless",
        json!({ "age": 1, "_publisherID": m::r("penguin") }),
    )
}

fn execute(id: &'static str, requests: Vec<Actions>) {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = library(&dir.path().join("score.wasm"));
    actions.extend(requests);
    TestCase {
        id,
        client_types: Some(super::RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn mutation_explain_counts_the_computed_filter_match() {
    execute(
        integration_test::scenario_id!(),
        vec![
            read(
                1,
                r#"mutation @explain(type: execute) { update_Author(filter: {displayName: {_eq: "Ada"}}, input: {age: 99}) { name } }"#,
                m::explain_target("updateNode", false, 0, json!({"iterations": 2, "updates": 1})),
            ),
            read(
                1,
                r#"query { Author(filter: {age: {_eq: 99}}) { name } }"#,
                json!({"Author": [{"name": "Ada"}]}),
            ),
        ],
    );
}

/// Each filter reaches the related collection along another plan: a relation
/// nothing selects, one behind an index, one under `_or`, one two relations
/// away, and the array side, selected or not.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_relation_filter_decides_on_a_policy_collections_computed_value() {
    execute(
        integration_test::scenario_id!(),
        vec![
            read(
                1,
                r#"query { Book(filter: {author: {displayName: {_eq: "Ada"}}}) { title } }"#,
                json!({ "Book": [{ "title": "One" }] }),
            ),
            read(
                1,
                r#"query @explain(type: execute) { Book(filter: {author: {displayName: {_eq: "Ada"}}}) { title } }"#,
                m::explain_target(
                    "selectNode",
                    false,
                    0,
                    json!({"iterations": 2, "filterMatches": 1}),
                ),
            ),
            read(
                1,
                r#"query { Author(filter: {displayName: {_eq: "Grace"}}, order: {name: ASC}, limit: 1) { name displayName } }"#,
                json!({"Author": [{"name": "Grace", "displayName": "Grace"}]}),
            ),
            read(
                1,
                r#"query { Book(filter: {author: {name: {_eq: "Ada"}, displayName: {_eq: "Ada"}}}) { title } }"#,
                json!({ "Book": [{ "title": "One" }] }),
            ),
            read(
                1,
                r#"query { Book(filter: {author: {name: {_eq: "Ada"}, displayName: {_eq: "Grace"}}}) { title } }"#,
                json!({ "Book": [] }),
            ),
            read(
                1,
                r#"query { Book(filter: {_or: [{title: {_eq: "None"}}, {author: {displayName: {_eq: "Grace"}}}]}) { title } }"#,
                json!({ "Book": [{ "title": "Two" }] }),
            ),
            read(
                1,
                r#"query { Review(filter: {book: {author: {displayName: {_eq: "Grace"}}}}) { stars } }"#,
                json!({ "Review": [{ "stars": 3 }] }),
            ),
            read(
                1,
                r#"query { Publisher(filter: {authors: {displayName: {_eq: "Grace"}}}) { name } }"#,
                json!({ "Publisher": [{ "name": "Penguin" }] }),
            ),
            read(
                1,
                r#"query { Publisher(filter: {authors: {name: {_eq: "Ada"}, displayName: {_eq: "Ada"}}}) { name authors(order: {name: ASC}) { name } } }"#,
                json!({ "Publisher": [{
                    "name": "Penguin",
                    "authors": [{ "name": "Ada" }, { "name": "Grace" }]
                }] }),
            ),
            read(
                1,
                r#"query { Book(order: {author: {displayName: DESC}}) { title } }"#,
                json!({ "Book": [{ "title": "Two" }, { "title": "One" }] }),
            ),
            // Grace is hidden from this reader, so no book of hers matches.
            read(
                2,
                r#"query { Book(filter: {author: {displayName: {_eq: "Grace"}}}) { title } }"#,
                json!({ "Book": [] }),
            ),
            nameless(),
            add(
                "Book",
                "three",
                json!({ "title": "Three", "_authorID": m::r("nameless") }),
            ),
            Request {
                request:
                    r#"query { Book(filter: {author: {displayName: {_eq: "Ada"}}}) { title } }"#
                        .into(),
                expected_data: json!(null),
                expected_error: Some("function field displayName failed to compute".into()),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            read(
                2,
                r#"query { Book(filter: {author: {displayName: {_eq: "Ada"}}}) { title } }"#,
                json!({ "Book": [{ "title": "One" }] }),
            ),
        ],
    );
}

/// An aggregate over a relation counts and sums on the computed value of the
/// related documents the caller may read.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_relation_aggregate_decides_on_a_policy_collections_computed_value() {
    let count =
        r#"query { Publisher { name COUNT(authors: {filter: {displayName: {_eq: "Grace"}}}) } }"#;
    let sum = r#"query { Publisher { SUM(authors: {field: age, filter: {displayName: {_eq: "Ada"}}}) } }"#;
    let first_ada = r#"query { Publisher { COUNT(authors: {filter: {displayName: {_eq: "Ada"}}, limit: 1}) } }"#;
    let first_grace = r#"query { Publisher { COUNT(authors: {filter: {displayName: {_eq: "Grace"}}, limit: 1}) } }"#;
    execute(
        integration_test::scenario_id!(),
        vec![
            read(
                1,
                count,
                json!({ "Publisher": [{ "name": "Penguin", "COUNT": 1 }] }),
            ),
            read(1, sum, json!({ "Publisher": [{ "SUM": 41 }] })),
            // The limit counts the documents the filter keeps.
            read(1, first_ada, json!({ "Publisher": [{ "COUNT": 1 }] })),
            read(1, first_grace, json!({ "Publisher": [{ "COUNT": 1 }] })),
            add(
                "Author",
                "unscored",
                json!({"name": "Aardvark", "_publisherID": m::r("penguin")}),
            ),
            read(
                1,
                r#"query { Publisher { AVG(authors: {field: score, order: {name: ASC}, limit: 1}) } }"#,
                json!({"Publisher": [{"AVG": 10}]}),
            ),
            read(
                1,
                r#"query { Publisher { AVG(authors: {field: score, order: {name: ASC}, offset: 1, limit: 1}) } }"#,
                json!({"Publisher": [{"AVG": 10}]}),
            ),
            read(
                1,
                r#"query { Publisher { AVG(authors: {field: score, order: {name: ASC}, offset: 2, limit: 1}) } }"#,
                json!({"Publisher": [{"AVG": 0}]}),
            ),
            nameless(),
            read(
                2,
                count,
                json!({ "Publisher": [{ "name": "Penguin", "COUNT": 0 }] }),
            ),
            read(2, sum, json!({ "Publisher": [{ "SUM": 41 }] })),
        ],
    );
}
