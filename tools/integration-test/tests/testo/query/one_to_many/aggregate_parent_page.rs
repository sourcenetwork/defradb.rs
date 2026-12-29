use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

fn author(actions: &mut Vec<Action>, name: &'static str, books: usize) {
    author_at(actions, name, books, None);
}

fn author_at(
    actions: &mut Vec<Action>,
    name: &'static str,
    books: usize,
    publisher: Option<&'static str>,
) {
    let mut doc = json!({ "name": name });
    if let Some(publisher) = publisher {
        doc["_publisherID"] = json!(m::r(publisher));
    }
    actions.push(
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(doc),
            common: Common {
                capture: captures([(name, "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    for number in 1..=books {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "number": number, "_authorID": m::r(name) })),
                ..Default::default()
            }
            .into(),
        );
    }
}

fn authors() -> Vec<Action> {
    let mut actions = vec![AddCollection {
        sdl: "type Book { number: Int author: Author } type Author { name: String published: [Book] }"
            .into(),
        ..Default::default()
    }
    .into()];
    author(&mut actions, "A", 1);
    author(&mut actions, "B", 2);
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.parent-page")]
fn pages_count_matching_parents() {
    let mut actions = authors();
    let b = json!({ "name": "B", "publishedCount": 2 });
    let c = json!({ "name": "C", "publishedCount": 3 });
    actions.push(
        Request {
            request: r#"query {
                Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}, limit: 1) {
                    name publishedCount: COUNT(published: {})
                }
                end: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}, offset: 1) {
                    name publishedCount: COUNT(published: {})
                }
            }"#
            .into(),
            expected_data: json!({ "Author": [b], "end": [] }),
            ..Default::default()
        }
        .into(),
    );
    author(&mut actions, "C", 3);
    actions.push(
        Request {
            request: r#"query {
                all: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}) {
                    name publishedCount: COUNT(published: {})
                }
                first: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}, limit: 1) {
                    name publishedCount: COUNT(published: {})
                }
                second: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}, offset: 1, limit: 1) {
                    name publishedCount: COUNT(published: {})
                }
                rest: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {name: ASC}, offset: 1, limit: 0) {
                    name publishedCount: COUNT(published: {})
                }
                beyond: Author(filter: {_alias: {publishedCount: {_gt: 1}}}, offset: 5) {
                    name publishedCount: COUNT(published: {})
                }
                plain: Author(order: {name: ASC}, offset: 1, limit: 1) {
                    name publishedCount: COUNT(published: {})
                }
            }"#
            .into(),
            expected_data: json!({
                "all": [b, c], "first": [b], "second": [c], "rest": [c], "beyond": [], "plain": [b]
            }),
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
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.parent-page")]
fn pages_follow_aggregate_order() {
    let mut actions = authors();
    author(&mut actions, "C", 3);
    actions.push(
        Request {
            request: r#"query {
                Author(filter: {_alias: {publishedCount: {_gt: 1}}}, order: {_alias: {publishedCount: DESC}}, limit: 1) {
                    name publishedCount: COUNT(published: {})
                    published(order: {number: DESC}, limit: 1) { number }
                }
                next: Author(filter: {_alias: {total: {_gt: 1}}}, order: {_alias: {total: DESC}}, offset: 1) {
                    name total: SUM(published: {field: number})
                }
            }"#
            .into(),
            expected_data: json!({
                "Author": [{ "name": "C", "publishedCount": 3, "published": [{ "number": 3 }] }],
                "next": [{ "name": "B", "total": 3 }]
            }),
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
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.parent-page")]
fn mixed_order_keeps_publisher_before_count() {
    let mut actions = vec![AddCollection {
        sdl: "type Publisher { name: String authors: [Author] }
              type Author { name: String publisher: Publisher published: [Book] }
              type Book { number: Int author: Author }"
            .into(),
        ..Default::default()
    }
    .into()];
    for name in ["A", "B"] {
        actions.push(
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({"name":name})),
                common: Common {
                    capture: captures([(name, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    author_at(&mut actions, "alpha", 2, Some("A"));
    author_at(&mut actions, "beta", 3, Some("B"));
    actions.push(Request {
        request: r#"{
            first: Author(filter: {_alias: {n: {_gt: 1}}}, order: [{publisher: {name: ASC}}, {_alias: {n: DESC}}], limit: 1) {
                name n: COUNT(published: {})
            }
            shown: Author(filter: {_alias: {n: {_gt: 1}}}, order: [{publisher: {name: ASC}}, {_alias: {n: DESC}}], limit: 1) {
                name n: COUNT(published: {}) publisher { name }
            }
            reversed: Author(filter: {_alias: {n: {_gt: 1}}}, order: [{_alias: {n: DESC}}, {publisher: {name: ASC}}], limit: 1) {
                name n: COUNT(published: {})
            }
        }"#.into(),
        expected_data: json!({
            "first": [{"name": "alpha", "n": 2}],
            "shown": [{"name": "alpha", "n": 2, "publisher": {"name":"A"}}],
            "reversed": [{"name": "beta", "n": 3}]
        }),
        ..Default::default()
    }.into());
    author_at(&mut actions, "gamma", 4, Some("A"));
    actions.push(Request {
        request: r#"{
            Author(filter: {_alias: {n: {_gt: 1}}}, order: [{publisher: {name: ASC}}, {_alias: {n: DESC}}], offset: 1, limit: 1) {
                name n: COUNT(published: {})
            }
        }"#.into(),
        expected_data: json!({"Author": [{"name": "alpha", "n": 2}]}),
        ..Default::default()
    }.into());
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.parent-page")]
fn paging_preserves_alias_validation() {
    let mut actions = authors();
    actions.push(
        Request {
            request: r#"query {
                Author(filter: {_alias: {missing: {_gt: 1}}}, limit: 1) {
                    name publishedCount: COUNT(published: {})
                }
            }"#
            .into(),
            expected_error: Some("field or alias not found. Name: missing".into()),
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
