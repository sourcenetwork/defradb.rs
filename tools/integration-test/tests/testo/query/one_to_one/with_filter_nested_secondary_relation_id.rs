//! Secondary relation ID conditions nested inside logical filters.

use integration_test::actions::{Actions, AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn setup() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type Book { title: String points: [Int!] publisher: Publisher } \
                  type Publisher { name: String book: Book @primary company: Company editions: [Edition] } \
                  type Company { name: String publisher: Publisher @primary } \
                  type Edition { title: String publisher: Publisher }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title": "Linked", "points": [1, 0]})),
            common: Common {
                capture: captures([("book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title": "Orphan 1", "points": [1, 0]})),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title": "Orphan 2", "points": [-1, 0]})),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Publisher".into(),
            doc_map: Some(json!({"name": "Alice", "_bookID": m::r("book")})),
            common: Common {
                capture: captures([("publisher", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Company".into(),
            doc_map: Some(json!({"name": "Acme", "_publisherID": m::r("publisher")})),
            common: Common {
                capture: captures([("company", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn run(request: Text, expected: Value) {
    let mut actions = setup();
    actions.push(
        Request {
            request,
            expected_data: expected,
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn with_publisher(before: &'static str, after: &'static str) -> Text {
    Text::concat([
        Text::from(before),
        Text::reference("publisher"),
        Text::from(after),
    ])
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn or_with_secondary_relation_id_matches_related() {
    run(
        with_publisher(
            r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
            r#""}}]}) { title } }"#,
        ),
        json!({"Book": [{"title": "Linked"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn not_with_null_secondary_relation_id_matches_related() {
    run(
        Text::from(r#"query { Book(filter: {_not: {_publisherID: {_eq: null}}}) { title } }"#),
        json!({"Book": [{"title": "Linked"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn not_with_related_secondary_relation_id_matches_orphans() {
    run(
        with_publisher(
            r#"query { Book(filter: {_not: {_publisherID: {_eq: ""#,
            r#""}}}, order: {title: ASC}) { title } }"#,
        ),
        json!({"Book": [{"title": "Orphan 1"}, {"title": "Orphan 2"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn or_with_secondary_relation_id_and_sibling_matches_either() {
    run(
        with_publisher(
            r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
            r#""}}, {title: {_eq: "Orphan 2"}}]}, order: {title: ASC}) { title } }"#,
        ),
        json!({"Book": [{"title": "Linked"}, {"title": "Orphan 2"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn deeply_nested_secondary_relation_id_is_evaluated() {
    run(
        Text::from(
            r#"query { Book(filter: {_and: [
                {_or: [{_publisherID: {_eq: null}}, {title: {_eq: "Linked"}}]},
                {_not: {_and: [{title: {_eq: "Orphan 1"}}, {_publisherID: {_eq: null}}]}}
            ]}, order: {title: ASC}) { title } }"#,
        ),
        json!({"Book": [{"title": "Linked"}, {"title": "Orphan 2"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn nested_secondary_relation_id_keeps_selected_relation() {
    run(
        with_publisher(
            r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
            r#""}}, {title: {_eq: "Orphan 1"}}]}, order: {title: ASC}) {
                title _publisherID publisher { name } } }"#,
        ),
        json!({"Book": [
            {"title": "Linked", "_publisherID": m::r("publisher"), "publisher": {"name": "Alice"}},
            {"title": "Orphan 1", "_publisherID": null, "publisher": null},
        ]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn nested_secondary_relation_id_with_relation_object_filter() {
    run(
        Text::from(
            r#"query { Book(filter: {_or: [
                {_and: [{_publisherID: {_eq: null}}, {title: {_eq: "Orphan 2"}}]},
                {publisher: {name: {_eq: "Alice"}}}
            ]}, order: {title: ASC}) { title } }"#,
        ),
        json!({"Book": [{"title": "Linked"}, {"title": "Orphan 2"}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn filtered_relation_selection_does_not_hide_the_parent_id() {
    run(
        with_publisher(
            r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
            r#""}}, {title: {_eq: "Orphan 1"}}]}, order: {title: ASC}) {
                title publisher(filter: {name: {_eq: "Bob"}}) { name } } }"#,
        ),
        json!({"Book": [
            {"title": "Linked", "publisher": null},
            {"title": "Orphan 1", "publisher": null},
        ]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn a_relation_path_in_a_dropped_logical_operator_still_gets_its_join() {
    run(
        Text::from(
            r#"query { Book(filter: {_or: [
                {_publisherID: {_eq: null}},
                {publisher: {company: {name: {_eq: "Acme"}}}}
            ]}, order: {title: ASC}) { title } }"#,
        ),
        json!({"Book": [
            {"title": "Linked"},
            {"title": "Orphan 1"},
            {"title": "Orphan 2"},
        ]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn and_keeps_its_scalar_conjunct_at_the_scan() {
    let mut actions = setup();
    actions.push(
        Request {
            request: with_publisher(
                r#"query { Book(filter: {_and: [{title: {_eq: "Linked"}}, {_publisherID: {_eq: ""#,
                r#""}}]}) { title } }"#,
            ),
            expected_data: json!({"Book": [{"title": "Linked"}]}),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: Text::from(
                r#"query { Book(filter: {_and: [{title: {_eq: "Orphan 1"}}, {_publisherID: {_eq: null}}]}) { title } }"#,
            ),
            expected_data: json!({"Book": [{"title": "Orphan 1"}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn nested_secondary_relation_id_combines_with_similarity_filter() {
    run(
        with_publisher(
            r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
            r#""}}, {title: {_eq: "Orphan 2"}}], _alias: {score: {_gt: 0.8}}}) {
                title score: SIMILARITY(points: {vector: [1, 0]}) } }"#,
        ),
        json!({"Book": [{
            "title": "Linked",
            "score": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0])),
        }]}),
    );
}

fn two_publishers() -> Vec<Actions> {
    let mut actions = setup();
    let cases: [Actions; 2] = [
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title": "Other Linked"})),
            common: Common {
                capture: captures([("other_book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Publisher".into(),
            doc_map: Some(json!({"name": "Other Publisher", "_bookID": m::r("other_book")})),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(cases);
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn nested_document_id_uses_the_side_that_stores_the_link() {
    let mut actions = two_publishers();
    for (selection, linked) in [
        ("title", json!({"title":"Linked"})),
        (
            "title publisher { name }",
            json!({"title":"Linked","publisher":{"name":"Alice"}}),
        ),
    ] {
        for (condition, matches) in [
            (r#"publisher: {_docID: {_eq: "ID"}}"#, true),
            (
                r#"publisher: {_docID: {_eq: "ID"}, name: {_eq: "Alice"}}"#,
                true,
            ),
            (
                r#"publisher: {_docID: {_eq: "ID"}, name: {_eq: "Other Publisher"}}"#,
                false,
            ),
            (r#"_publisherID: {_eq: "ID"}"#, true),
        ] {
            let (before, after) = condition.split_once("\"ID\"").unwrap();
            actions.push(
                Request {
                    request: Text::concat([
                        Text::from(format!("{{ Book(filter: {{{before}\"")),
                        Text::reference("publisher"),
                        Text::from(format!("\"{after}}}) {{ {selection} }} }}")),
                    ]),
                    expected_data: if matches {
                        json!({"Book":[linked]})
                    } else {
                        json!({"Book":[]})
                    },
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"{ Publisher(filter: {book: {_docID: {_eq: ""#),
                Text::reference("book"),
                Text::from(r#""}}}) { name } }"#),
            ]),
            expected_data: json!({"Publisher":[{"name":"Alice"}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn secondary_relation_id_equality_distinguishes_linked_rows() {
    let mut actions = two_publishers();
    let cases: [Actions; 2] = [
        Request {
            request: with_publisher(
                r#"query { Book(filter: {_or: [{_publisherID: {_eq: ""#,
                r#""}}]}) { title } }"#,
            ),
            expected_data: json!({"Book": [{"title": "Linked"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: with_publisher(
                r#"query { Book(filter: {_not: {_publisherID: {_eq: ""#,
                r#""}}}, order: {title: ASC}) { title } }"#,
            ),
            expected_data: json!({"Book": [
                {"title": "Orphan 1"}, {"title": "Orphan 2"}, {"title": "Other Linked"},
            ]}),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(cases);
    TestCase::from_actions(actions).execute();
}

#[test]
fn relation_object_or_combines_with_similarity_filter() {
    run(
        Text::from(
            r#"query { Book(filter: {
                _or: [{publisher: {name: {_eq: "Alice"}}}, {title: {_eq: "Orphan 2"}}]
                _alias: {score: {_gt: 0.8}}
            }) { title score: SIMILARITY(points: {vector: [1, 0]}) } }"#,
        ),
        json!({"Book": [{
            "title": "Linked",
            "score": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0])),
        }]}),
    );
}

#[test]
fn filter_keeps_multiple_paths_under_an_unselected_relation() {
    let mut actions = setup();
    for (company, book) in [("Acme", "Missing"), ("Missing", "Linked")] {
        actions.push(
            Request {
                request: format!(
                    r#"query {{ Book(filter: {{_or: [
                        {{publisher: {{company: {{name: {{_eq: "{company}"}}}}}}}}
                        {{publisher: {{book: {{title: {{_eq: "{book}"}}}}}}}}
                    ]}}) {{ title }} }}"#,
                )
                .into(),
                expected_data: json!({"Book": [{"title": "Linked"}]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

#[test]
fn deep_filter_paths_work_with_or_without_the_first_relation_selected() {
    let mut actions = setup();
    for filter in [
        r#"{publisher: {book: {publisher: {name: {_eq: "Alice"}}}}}"#,
        r#"{_or: [{publisher: {book: {title: {_eq: "Missing"}}}},
                 {publisher: {book: {publisher: {name: {_eq: "Alice"}}}}}]}"#,
    ] {
        for (fields, row) in [
            ("name", json!({"name": "Acme"})),
            (
                "name publisher { name }",
                json!({"name": "Acme", "publisher": {"name": "Alice"}}),
            ),
        ] {
            actions.push(
                Request {
                    request: format!("query {{ Company(filter: {filter}) {{ {fields} }} }}").into(),
                    expected_data: json!({"Company": [row]}),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    TestCase::from_actions(actions).execute();
}

#[test]
fn filter_through_an_array_under_a_selected_relation_matches_any_child() {
    let mut actions = setup();
    for title in ["First edition", "Second edition"] {
        actions.push(
            AddDoc {
                collection: "Edition".into(),
                doc_map: Some(json!({"title": title, "_publisherID": m::r("publisher")})),
                ..Default::default()
            }
            .into(),
        );
    }
    for (title, rows) in [
        (
            "First edition",
            json!([{"name": "Acme", "publisher": {"name": "Alice"}}]),
        ),
        (
            "Second edition",
            json!([{"name": "Acme", "publisher": {"name": "Alice"}}]),
        ),
        ("Missing edition", json!([])),
    ] {
        actions.push(Request {
            request: format!(
                r#"query {{ Company(filter: {{publisher: {{editions: {{title: {{_eq: "{title}"}}}}}}}}) {{
                    name publisher {{ name }}
                }} }}"#,
            ).into(),
            expected_data: json!({"Company": rows}),
            ..Default::default()
        }.into());
    }
    TestCase::from_actions(actions).execute();
}

#[test]
fn parent_relation_filter_uses_the_filtered_child_in_both_forms() {
    let mut actions = setup();
    for filter in [
        r#"{publisher: {name: {_eq: "Alice"}}}"#,
        r#"{_or: [{title: {_eq: "Nope"}}, {publisher: {name: {_eq: "Alice"}}}]}"#,
    ] {
        actions.push(
            Request {
                request: format!(
                    r#"query {{ Book(filter: {filter}, order: {{title: ASC}}) {{
                        title publisher(filter: {{name: {{_eq: "Bob"}}}}) {{ name }}
                    }} }}"#,
                )
                .into(),
                expected_data: json!({"Book": []}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn nested_selection_resolves_secondary_ids_before_filtering() {
    let mut actions = setup();
    for name in ["Bob", "Carol"] {
        actions.push(
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({"name": name})),
                common: Common {
                    capture: captures([(name, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for (title, publisher) in [
        ("First", "publisher"),
        ("Second", "Bob"),
        ("Third", "Carol"),
    ] {
        actions.push(
            AddDoc {
                collection: "Edition".into(),
                doc_map: Some(json!({"title": title, "_publisherID": m::r(publisher)})),
                ..Default::default()
            }
            .into(),
        );
    }
    let requests: [Actions; 4] = [
        Request {
            request: Text::from(
                r#"query { Edition(order: {title: ASC}) {
                    title publisher(filter: {_or: [
                        {_not: {_companyID: {_eq: null}}},
                        {name: {_eq: "Bob"}}
                    ]}) { name }
                } }"#,
            ),
            expected_data: json!({"Edition": [
                {"title": "First", "publisher": {"name": "Alice"}},
                {"title": "Second", "publisher": {"name": "Bob"}},
                {"title": "Third", "publisher": null},
            ]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from(
                r#"query { Edition(order: {title: ASC}) {
                    title publisher(filter: {_or: [
                        {_not: {_companyID: {_eq: null}}},
                        {name: {_eq: "Bob"}}
                    ]}) { name _companyID company { name } }
                } }"#,
            ),
            expected_data: json!({"Edition": [
                {"title": "First", "publisher": {"name": "Alice", "_companyID": m::r("company"),
                    "company": {"name": "Acme"}}},
                {"title": "Second", "publisher": {"name": "Bob", "_companyID": null,
                    "company": null}},
                {"title": "Third", "publisher": null},
            ]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from(
                r#"query { Edition(order: {title: ASC}) {
                    title publisher(filter: {company: {name: {_eq: "Acme"}}}) {
                        name _companyID
                    }
                } }"#,
            ),
            expected_data: json!({"Edition": [
                {"title": "First", "publisher": {
                    "name": "Alice", "_companyID": m::r("company")
                }},
                {"title": "Second", "publisher": null},
                {"title": "Third", "publisher": null},
            ]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::from(
                r#"query { Edition(order: {title: ASC}) {
                    title publisher(filter: {_and: [
                        {_not: {_companyID: {_eq: null}}},
                        {company: {name: {_eq: "Acme"}}}
                    ]}) { name }
                } }"#,
            ),
            expected_data: json!({"Edition": [
                {"title": "First", "publisher": {"name": "Alice"}},
                {"title": "Second", "publisher": null},
                {"title": "Third", "publisher": null},
            ]}),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(requests);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn inaccessible_secondary_relation_id_is_hidden() {
    let policy = r#"
description: a policy for private publishers
name: private_publishers
resources:
- name: publisher
  permissions:
  - expr: reader
    name: read
  - expr: admin
    name: update
  - expr: admin
    name: delete
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    TestCase::from_actions(vec![
        AddDACPolicy {
            policy: policy.into(),
            expected_data: json!({"policyID": m::nonempty_string()}),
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
                Text::from("type Book { title: String publisher: Publisher } "),
                Text::from(r#"type Publisher @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "publisher") { name: String book: Book @primary }"#),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title": "public"})),
            common: Common {
                capture: captures([("book", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Publisher".into(),
            doc_map: Some(json!({"name": "private", "_bookID": m::r("book")})),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("publisher", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Book { title _publisherID } }".into(),
            expected_data: json!({"Book": [{"title": "public", "_publisherID": null}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Book { title _publisherID } }".into(),
            expected_data: json!({"Book": [{
                "title": "public", "_publisherID": m::r("publisher")
            }]}),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
