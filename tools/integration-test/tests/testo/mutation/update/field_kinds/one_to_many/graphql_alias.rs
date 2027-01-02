//! Exercise the GraphQL relation input, not the collection update action.
use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn author(name: &str, id: &str) -> Actions {
    AddDoc {
        collection: "Author".into(),
        doc_map: Some(json!({"name":name})),
        common: Common {
            capture: captures([(id, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn update(author: Text) -> Text {
    Text::concat([
        Text::from(r#"mutation { update_Book(docID: ""#),
        Text::reference("book"),
        Text::from(r#"", input: {author: ""#),
        author,
        Text::from(r#""}) { _docID } }"#),
    ])
}

fn linked_to(id: &str, name: &str) -> Actions {
    Request {
        request: "{ Book { _docID _authorID author { _docID name } } }".into(),
        expected_data: json!({ "Book": [{
            "_docID": m::r("book"), "_authorID": m::r(id),
            "author": { "_docID": m::r(id), "name": name }
        }]}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.mutation.relation.update_alias")]
fn an_invalid_graphql_author_update_preserves_the_existing_relation() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Book { name: String author: Author }
                      type Author { name: String published: [Book] }"
                    .into(),
                ..Default::default()
            }
            .into(),
            author("Ada", "original"),
            author("Grace", "replacement"),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "name": "Notes", "author": m::r("original") })),
                common: Common {
                    capture: captures([("book", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            linked_to("original", "Ada"),
            Request {
                request: update(Text::from("bae-35953ca-518d-9e6b-9ce6cd00eff5")),
                expected_error: Some(
                    r#"uuid: incorrect UUID length 30 in string "35953ca-518d-9e6b-9ce6cd00eff5""#
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            linked_to("original", "Ada"),
            Request {
                request: update(Text::reference("replacement")),
                expected_data: json!({ "update_Book": [{ "_docID": m::r("book") }] }),
                ..Default::default()
            }
            .into(),
            linked_to("replacement", "Grace"),
        ])
    }
    .execute();
}
