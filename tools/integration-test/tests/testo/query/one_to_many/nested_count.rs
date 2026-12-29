use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn counts(id: &'static str, request: &str, expected_data: serde_json::Value) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Author { name: String books: [Book] }
                      type Book { title: String author: Author chapters: [Chapter] notes: [Note] }
                      type Chapter { number: Int book: Book }
                      type Note { body: String book: Book }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name":"Ada"})),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":"Atlas", "_authorID":m::r("ada")})),
                common: Common {
                    capture: captures([("atlas", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":"Blank", "_authorID":m::r("ada")})),
                common: Common {
                    capture: captures([("blank", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Chapter".into(),
                docs: Some(
                    (1..=3)
                        .map(|number| json!({"number":number, "_bookID":m::r("atlas")}))
                        .collect(),
                ),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({"body":"Afterword", "_bookID":m::r("atlas")})),
                ..Default::default()
            }
            .into(),
            Request {
                request: request.into(),
                expected_data,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.relation.nested-count")]
fn each_book_owns_its_chapter_count() {
    let books = json!([
        {"_docID":m::r("atlas"),"title":"Atlas","total":3},
        {"_docID":m::r("blank"),"title":"Blank","total":0}
    ]);
    counts(integration_test::scenario_id!(), "{
        Book(order:{title:ASC}) { _docID title total: COUNT(chapters:{}) }
        Author { total: COUNT(books:{}) books(order:{title:ASC}) { _docID title total: COUNT(chapters:{}) } }
    }", json!({"Book":books,"Author":[{"total":2,"books":books}]}));
}

#[test]
#[mantra_macros::req_test("defra.query.relation.nested-count")]
fn each_relation_contributes_to_the_nested_count() {
    counts(
        integration_test::scenario_id!(),
        "{
        Author { books(order:{title:ASC}) {
            title annotations: notes { body }
            latest: chapters(filter:{number:{_gt:1}}, order:{number:DESC}) { number }
            both: COUNT(chapters:{}, notes:{})
            again: COUNT(chapters:{limit:1})
        } }
    }",
        json!({"Author":[{"books":[
            {"title":"Atlas","annotations":[{"body":"Afterword"}],"latest":[{"number":3},{"number":2}],"both":4,"again":1},
            {"title":"Blank","annotations":[],"latest":[],"both":0,"again":0}
        ]}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation.nested-count")]
fn a_single_author_projects_counts_with_and_without_a_name() {
    counts(
        integration_test::scenario_id!(),
        "{
        Book(filter:{title:{_eq:\"Atlas\"}}) { author { name COUNT(books:{}) } }
        only: Book(filter:{title:{_eq:\"Blank\"}}) { author { COUNT(books:{}) } }
    }",
        json!({"Book":[{"author":{"name":"Ada","COUNT":2}}],"only":[{"author":{"COUNT":2}}]}),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.relation.nested-count")]
fn the_display_join_and_filtered_count_use_different_inputs() {
    counts(
        integration_test::scenario_id!(),
        "{
        Author { books(order:{title:ASC}) {
            title chapters(filter:{number:{_eq:1}}) { number }
            later: COUNT(chapters:{filter:{number:{_gt:1}}})
            all: COUNT(chapters:{})
        } }
    }",
        json!({"Author":[{"books":[
            {"title":"Atlas","chapters":[{"number":1}],"later":2,"all":3},
            {"title":"Blank","chapters":[],"later":0,"all":0}
        ]}]}),
    );
}
