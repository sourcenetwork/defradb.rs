use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn library() -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Author { name: String books: [Book] articles: [Article] }
                  type Book { score: Int author: Author }
                  type Article { rating: Int author: Author }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"name":"Ann"})),
            common: Common {
                capture: captures([("ann", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (collection, field, values) in [("Book", "score", [1, 4]), ("Article", "rating", [7, 9])] {
        for value in values {
            actions.push(
                AddDoc {
                    collection: collection.into(),
                    doc_map: Some(json!({(field):value, "_authorID":m::r("ann")})),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.inputs")]
fn the_count_reads_the_matching_selection_alias() {
    let mut actions = library();
    for fields in [
        "low: books(filter: {score: {_lt: 3}}) {score} all: books {score}",
        "all: books {score} low: books(filter: {score: {_lt: 3}}) {score}",
    ] {
        actions.push(
            Request {
                request: format!("{{ Author {{ {fields} n: COUNT(books: {{}}) }} }}").into(),
                expected_data: json!({"Author":[{
                    "low":[{"score":1}], "all":m::unordered(json!([{"score":1},{"score":4}])), "n":2
                }]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.inputs")]
fn both_targets_read_their_own_full_join() {
    let mut actions = library();
    for args in [
        "books: {field: score}, articles: {field: rating}",
        "articles: {field: rating}, books: {field: score}",
    ] {
        actions.push(
            Request {
                request: format!(
                    "{{ Author {{ books(filter: {{score: {{_lt: 3}}}}) {{score}}
                        articles(filter: {{rating: {{_lt: 8}}}}) {{rating}}
                        total: SUM({args}) }} }}"
                )
                .into(),
                expected_data: json!({"Author":[{
                    "books":[{"score":1}], "articles":[{"rating":7}], "total":21
                }]}),
                ..Default::default()
            }
            .into(),
        );
    }
    // The second sum reuses the two private joins in the opposite order.
    actions.push(
        Request {
            request: "{ Author { books(filter: {score: {_lt: 3}}) {score}
                articles(filter: {rating: {_lt: 8}}) {rating}
                total: SUM(books: {field: score}, articles: {field: rating})
                again: SUM(articles: {field: rating}, books: {field: score}) } }"
                .into(),
            expected_data: json!({"Author":[{
                "books":[{"score":1}], "articles":[{"rating":7}], "total":21, "again":21
            }]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
