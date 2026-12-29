use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::scenario::{captures, Common};
use integration_test::{m, test_case::TestCase};
use serde_json::json;
use testo::action::ActionInstance;

fn items() -> Vec<ActionInstance<Actions>> {
    let mut actions = vec![AddCollection {
        sdl: "type Item { team: String category: String variant: Int label: String }".into(),
        ..Default::default()
    }
    .into()];
    for (team, category, variant, label) in [
        ("A", Some("x"), 1, "one"),
        ("A", Some("x"), 1, "two"),
        ("A", Some("x"), 2, "three"),
        ("A", Some("y"), 1, "four"),
        ("B", Some("x"), 1, "five"),
        ("B", None, 1, "six"),
        ("B", None, 1, "seven"),
    ] {
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({
                    "team": team, "category": category, "variant": variant, "label": label
                })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

#[test]
#[mantra_macros::req_test("go.query.simple.group.aggregate.count")]
fn grouped_count_preserves_rendered_members() {
    let mut actions = items();
    actions.push(
        Request {
            request: "{ Item(groupBy: [team], order: {team: ASC}) {
                team n: COUNT(GROUP: {groupBy: [category]}) all: COUNT(GROUP: {})
                GROUP { category }
            } }"
            .into(),
            expected_data: json!({"Item": [
                {"team":"A", "n":2, "all":4, "GROUP":m::unordered(json!([
                    {"category":"x"}, {"category":"x"}, {"category":"x"}, {"category":"y"}
                ]))},
                {"team":"B", "n":2, "all":3, "GROUP":m::unordered(json!([
                    {"category":"x"}, {"category":null}, {"category":null}
                ]))}
            ]}),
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
#[mantra_macros::req_test("go.query.simple.group.aggregate.count")]
fn grouped_count_uses_unselected_keys_after_filter_and_window() {
    let mut actions = items();
    actions.push(
        Request {
            request: r#"{ Item(groupBy: [team], order: {team: ASC}) {
                team all: COUNT(GROUP: {})
                categories: COUNT(GROUP: {groupBy: [category]})
                pairs: COUNT(GROUP: {groupBy: [category, variant]})
                kept: COUNT(GROUP: {filter: {label: {_eq: "four"}}, groupBy: [category]})
                unlimited: COUNT(GROUP: {filter: {category: {_eq: "x"}}, limit: 0, offset: 1, groupBy: [category]})
                page: COUNT(GROUP: {filter: {category: {_eq: "x"}}, offset: 1, limit: 2, groupBy: [category]})
            } }"#
                .into(),
            expected_data: json!({"Item": [
                {"team":"A", "all":4, "categories":2, "pairs":3, "kept":1, "unlimited":1, "page":1},
                {"team":"B", "all":3, "categories":2, "pairs":2, "kept":0, "unlimited":0, "page":0}
            ]}),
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
#[mantra_macros::req_test("go.query.simple.group.aggregate.count")]
fn grouped_count_resolves_unselected_relation_ids() {
    let mut actions = vec![AddCollection {
        sdl: "type Book { title: String genre: String author: Author }
              type Author { name: String books: [Book] }"
            .into(),
        ..Default::default()
    }
    .into()];
    for name in ["Ann", "Ben"] {
        actions.push(
            AddDoc {
                collection: "Author".into(),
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
    for (title, author) in [("One", "Ann"), ("Two", "Ann"), ("Three", "Ben")] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":title, "genre":"history", "_authorID":m::r(author)})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: "{ Book(groupBy: [genre]) { genre n: COUNT(GROUP: {groupBy: [author]}) } }"
                .into(),
            expected_data: json!({"Book":[{"genre":"history", "n":2}]}),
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
#[mantra_macros::req_test("go.query.simple.group.aggregate.count")]
fn grouped_count_reads_reverse_ids_before_partitioning() {
    let mut actions: Vec<ActionInstance<Actions>> = vec![AddCollection {
        sdl: "type Book { title: String genre: String author: Author }
              type Author { name: String book: Book @primary }"
            .into(),
        ..Default::default()
    }
    .into()];
    for title in ["A", "B", "C", "D"] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":title, "genre":"history"})),
                common: Common {
                    capture: captures([(title, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for title in ["A", "B"] {
        actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name":"Sam", "_bookID":m::r(title)})),
                ..Default::default()
            }
            .into(),
        );
    }
    // Two different writers and one shared missing value, not four members
    // and not one group of unloaded slots.
    for key in ["author", "_authorID"] {
        actions.push(
            Request {
                request: format!("{{ Book(groupBy: [genre]) {{ genre n: COUNT(GROUP: {{groupBy: [{key}]}}) }} }}").into(),
                expected_data: json!({"Book":[{"genre":"history", "n":3}]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.group.aggregate.count")]
fn grouped_count_inside_nested_groups() {
    let mut actions = items();
    actions.push(
        Request {
            request: r#"{ Item(filter: {team: {_eq: "A"}}, groupBy: [team]) {
                team GROUP(groupBy: [category]) {
                    category n: COUNT(GROUP: {groupBy: [variant]})
                    GROUP(groupBy: [variant]) { variant n: COUNT(GROUP: {groupBy: [category]}) }
                }
            } }"#
                .into(),
            expected_data: json!({"Item": [{"team":"A", "GROUP":m::unordered(json!([
                {"category":"x", "n":2, "GROUP":m::unordered(json!([
                    {"variant":1,"n":1}, {"variant":2,"n":1}
                ]))},
                {"category":"y", "n":1, "GROUP":[{"variant":1,"n":1}]}
            ]))}]}),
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
