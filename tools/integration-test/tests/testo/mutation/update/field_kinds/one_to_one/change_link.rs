use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn doc(collection: &str, capture: &str, fields: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn links(published: Option<&str>, x_author: Option<&str>, y_author: Option<&str>) -> Actions {
    let linked = |id: &str| json!({ "_docID": m::r(id) });
    Request {
        request: r#"query($a: [ID!]!, $x: [ID!]!, $y: [ID!]!) {
            a: Author(docID: $a) { _docID name published { _docID } }
            x: Book(docID: $x) { _docID name author { _docID } }
            y: Book(docID: $y) { _docID name author { _docID } }
        }"#
        .into(),
        variables: Some(json!({ "a": [m::r("a")], "x": [m::r("x")], "y": [m::r("y")] })),
        expected_data: json!({
            "a": [{ "_docID": m::r("a"), "name": "A", "published": published.map(linked) }],
            "x": [{ "_docID": m::r("x"), "name": "X", "author": x_author.map(linked) }],
            "y": [{ "_docID": m::r("y"), "name": "Y", "author": y_author.map(linked) }],
        }),
        ..Default::default()
    }
    .into()
}

fn change_link(id: &'static str, target: Value, after: Actions) {
    TestCase {
        id,
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Book { name: String author: Author }
                      type Author { name: String published: Book @primary }"
                    .into(),
                ..Default::default()
            }
            .into(),
            doc("Book", "x", json!({ "name": "X" })),
            doc("Book", "y", json!({ "name": "Y" })),
            doc(
                "Author",
                "a",
                json!({ "name": "A", "_publishedID": m::r("x") }),
            ),
            links(Some("x"), Some("a"), None),
            UpdateDoc {
                collection: "Author".into(),
                doc_id: Text::reference("a"),
                doc_map: json!({ "_publishedID": target }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            after,
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.relation.change_primary")]
fn clearing_the_primary_reference_unlinks_both_sides() {
    change_link(
        integration_test::scenario_id!(),
        Value::Null,
        links(None, None, None),
    );
}

#[test]
#[mantra_macros::req_test("defra.mutation.relation.change_primary")]
fn replacing_the_primary_reference_moves_the_reverse_link() {
    change_link(
        integration_test::scenario_id!(),
        m::r("y"),
        links(Some("y"), None, Some("a")),
    );
}
