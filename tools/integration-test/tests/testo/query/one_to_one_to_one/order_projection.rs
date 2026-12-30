//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

fn doc(collection: &str, key: &str, fields: Value) -> Action {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(key, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn dataset(reverse: bool, inverse: bool) -> Vec<Action> {
    let (printed, publisher) = if inverse {
        ("", "@primary")
    } else {
        ("@primary", "")
    };
    let mut actions = vec![AddCollection {
        sdl: Text::Plain(format!(
            "type Publisher {{ name: String printed: Book {printed} }}
             type Book {{ name: String publisher: Publisher {publisher} author: Author @primary }}
             type Author {{ name: String published: Book }}"
        )),
        ..Default::default()
    }
    .into()];
    let mut rows = [
        ("John Grisham", "Painted House", "Old Publisher"),
        ("Cornelia Funke", "Theif Lord", "New Publisher"),
    ];
    if reverse {
        rows.reverse();
    }
    for (author, title, name) in rows {
        actions.push(doc("Author", author, json!({"name": author})));
        let mut book = json!({"name": title, "_authorID": m::r(author)});
        if inverse {
            actions.push(doc("Publisher", name, json!({"name": name})));
            book["_publisherID"] = m::r(name);
            actions.push(doc("Book", title, book));
        } else {
            actions.push(doc("Book", title, book));
            actions.push(doc(
                "Publisher",
                name,
                json!({"name": name, "_printedID": m::r(title)}),
            ));
        }
    }
    actions
}

fn request(order: &str, page: &str, selection: &str, rows: &[Value]) -> Action {
    Request {
        request: Text::Plain(format!(
            "{{ Publisher(order: {order}{page}) {{ name {selection} }} }}"
        )),
        expected_data: json!({"Publisher": rows}),
        ..Default::default()
    }
    .into()
}

fn by_author(id: &'static str, mut actions: Vec<Action>, selection: &str, mut rows: [Value; 2]) {
    for direction in ["ASC", "DESC"] {
        let order = format!("{{printed: {{author: {{name: {direction}}}}}}}");
        actions.push(request(&order, "", selection, &rows));
        actions.push(request(&order, ", limit: 1", selection, &rows[..1]));
        actions.push(request(
            &order,
            ", offset: 1, limit: 1",
            selection,
            &rows[1..],
        ));
        rows.reverse();
    }
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

fn library() -> Vec<Action> {
    let mut actions = vec![
        AddCollection {
            sdl: "type Library { name: String publishers: [Publisher] }
                  type Publisher { name: String library: Library printed: Book @primary }
                  type Book { title: String publisher: Publisher author: Author @primary }
                  type Author { name: String embedding: [Int!] published: Book }"
                .into(),
            ..Default::default()
        }
        .into(),
        doc("Library", "library", json!({"name": "Central"})),
    ];
    for (author, vector, title, publisher) in [
        ("Zoe", [0, 1], "North", "First"),
        ("Ada", [1, 0], "South", "Second"),
    ] {
        actions.push(doc(
            "Author",
            author,
            json!({"name": author, "embedding": vector}),
        ));
        actions.push(doc(
            "Book",
            title,
            json!({"title": title, "_authorID": m::r(author)}),
        ));
        actions.push(doc(
            "Publisher",
            publisher,
            json!({"name": publisher, "_libraryID": m::r("library"), "_printedID": m::r(title)}),
        ));
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn nested_order_keeps_the_author_name_private() {
    let mut actions = library();
    actions.push(
        Request {
            request: "{ Library { publishers(order: {printed: {author: {name: ASC}}}) {
                name printed { author { _docID } }
            } } }"
                .into(),
            expected_data: json!({"Library": [{"publishers": [
                {"name": "Second", "printed": {"author": {"_docID": m::r("Ada")}}},
                {"name": "First", "printed": {"author": {"_docID": m::r("Zoe")}}}
            ]}]}),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request:
                "{ Library { shelf: publishers(order: {printed: {author: {name: DESC}}}, limit: 1) {
                name printed { author { _docID } }
            } } }"
                    .into(),
            expected_data: json!({"Library": [{"shelf": [
                {"name": "First", "printed": {"author": {"_docID": m::r("Zoe")}}}
            ]}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn a_selected_similarity_alias_survives_ordering() {
    let mut actions = library();
    actions.push(request(
        "{printed: {author: {_alias: {score: DESC}}}}",
        "",
        "printed { author { score: SIMILARITY(embedding: {vector: [1, 0]}) } }",
        &[
            json!({"name": "Second", "printed": {"author": {
                "score": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0]))
            }}}),
            json!({"name": "First", "printed": {"author": {
                "score": m::similarity_score("COSINE", json!([0, 1]), json!([1, 0]))
            }}}),
        ],
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

fn names() -> [Value; 2] {
    [
        json!({"name": "New Publisher"}),
        json!({"name": "Old Publisher"}),
    ]
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn publisher_only() {
    by_author(
        integration_test::scenario_id!(),
        dataset(false, false),
        "",
        names(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn publisher_only_reversed() {
    by_author(
        integration_test::scenario_id!(),
        dataset(true, false),
        "",
        names(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn book_only() {
    by_author(
        integration_test::scenario_id!(),
        dataset(true, false),
        "printed { name }",
        [
            json!({"name": "New Publisher", "printed": {"name": "Theif Lord"}}),
            json!({"name": "Old Publisher", "printed": {"name": "Painted House"}}),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn author_id_only() {
    by_author(
        integration_test::scenario_id!(),
        dataset(false, false),
        "printed { author { _docID } }",
        [
            json!({"name": "New Publisher", "printed": {"author": {"_docID": m::r("Cornelia Funke")}}}),
            json!({"name": "Old Publisher", "printed": {"author": {"_docID": m::r("John Grisham")}}}),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn aliased_relations_keep_only_the_requested_id() {
    by_author(
        integration_test::scenario_id!(),
        dataset(false, false),
        "book: printed { writer: author { id: _docID } }",
        [
            json!({"name": "New Publisher", "book": {"writer": {"id": m::r("Cornelia Funke")}}}),
            json!({"name": "Old Publisher", "book": {"writer": {"id": m::r("John Grisham")}}}),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn author_name() {
    by_author(
        integration_test::scenario_id!(),
        dataset(true, false),
        "printed { author { name } }",
        [
            json!({"name": "New Publisher", "printed": {"author": {"name": "Cornelia Funke"}}}),
            json!({"name": "Old Publisher", "printed": {"author": {"name": "John Grisham"}}}),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn inverse_first_hop() {
    by_author(
        integration_test::scenario_id!(),
        dataset(true, true),
        "",
        names(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation_order.chain_projection")]
fn scalar_and_one_hop() {
    let mut actions = dataset(false, false);
    let mut rows = names();
    actions.push(request("{name: ASC}", "", "", &rows));
    actions.push(request("{printed: {name: DESC}}", "", "", &rows));
    rows.reverse();
    actions.push(request("{name: DESC}", "", "", &rows));
    actions.push(request("{printed: {name: ASC}}", "", "", &rows));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
