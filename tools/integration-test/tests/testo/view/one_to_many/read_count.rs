use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, RefreshViews, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

fn reads(cached: bool) -> Vec<ActionInstance<Actions>> {
    let mut actions = vec![AddCollection {
        sdl: "type Author { name: String books: [Book] } type Book { name: String author: Author }"
            .into(),
        ..Default::default()
    }
    .into()];
    for name in ["Ana", "Bo", "Cy"] {
        actions.push(
            AddDoc {
                collection: "Author".into(),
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
    for (author, title) in [("Ana", "A"), ("Ana", "B"), ("Bo", "C")] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"name": title, "_authorID": m::r(author)})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(AddView {
        query: "Author { name books { name } }".into(),
        sdl: format!("type Authors @materialized(if: {cached}) {{ name: String books: [BookView] }} interface BookView {{ name: String }}").into(),
        ..Default::default()
    }.into());
    if cached {
        actions.push(RefreshViews::default().into());
    }
    actions.push(
        Request {
            request: "{ Authors { name n: COUNT(books: {}) } }".into(),
            expected_data: json!({"Authors": m::unordered(json!([
                {"name":"Ana","n":2}, {"name":"Bo","n":1}, {"name":"Cy","n":0}
            ]))}),
            ..Default::default()
        }
        .into(),
    );
    for (field, selection) in [("books", "books"), ("titles", "titles: books")] {
        actions.push(
            Request {
                request: format!(
                    "{{ Authors {{ name n: COUNT(books: {{}}) {selection} {{ name }} }} }}"
                )
                .into(),
                expected_data: json!({"Authors": m::unordered(json!([
                    {"name":"Ana","n":2, (field): m::unordered(json!([{"name":"A"},{"name":"B"}]))},
                    {"name":"Bo","n":1, (field): [{"name":"C"}]},
                    {"name":"Cy","n":0, (field): []}
                ]))}),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.view.query.relation_count")]
fn count_live_children() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: reads(false),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query.relation_count")]
fn count_cached_children() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: reads(true),
        ..Default::default()
    }
    .execute();
}
