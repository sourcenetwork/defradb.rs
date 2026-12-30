//! The `order` of an aggregate over `GROUP`
//! (`defra.query.simple.group.aggregate.order`, #5723).

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn doc(collection: &str, doc_map: Value, capture: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc_map),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn items() -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Project { name: String items: [Item] } type Item { title: String kind: String points: Int project: Project @primary }".into(),
            ..Default::default()
        }
        .into(),
        doc("Project", json!({ "name": "p1" }), "p1"),
        doc("Project", json!({ "name": "p2" }), "p2"),
    ];
    for (title, kind, points, project) in [
        ("a", "bug", Some(3), "p1"),
        ("b", "bug", Some(5), "p2"),
        ("c", "bug", None, "p1"),
        ("d", "bug", Some(9), "p1"),
        ("e", "bug", Some(4), "p1"),
        ("f", "task", Some(7), "p1"),
        ("g", "task", Some(2), "p2"),
    ] {
        let mut item = json!({ "title": title, "kind": kind, "project": m::r(project) });
        if let Some(points) = points {
            item["points"] = json!(points);
        }
        actions.push(doc("Item", item, title));
    }
    actions
}

fn run(id: &'static str, clients: Option<&'static [ClientType]>, requests: Vec<Request>) {
    let mut actions = items();
    actions.extend(requests.into_iter().map(Actions::from));
    TestCase {
        id,
        client_types: clients,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn query(request: &str, expected: Value) -> Request {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
}

/// `aggregate` over the groups `bug` and `task`.
fn per_kind(aggregate: &str, bug: Value, task: Value) -> Request {
    query(
        &format!(
            "query {{ Item(groupBy: [kind], order: {{kind: ASC}}) {{ kind x: {aggregate} }} }}"
        ),
        json!({ "Item": [{ "kind": "bug", "x": bug }, { "kind": "task", "x": task }] }),
    )
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order")]
fn an_aggregate_over_a_group_takes_the_first_in_order() {
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            per_kind(
                "SUM(GROUP: {field: points, order: {points: DESC}, limit: 1})",
                json!(9),
                json!(7),
            ),
            per_kind(
                "SUM(GROUP: {field: points, order: {points: DESC}, limit: 2})",
                json!(14),
                json!(9),
            ),
            per_kind(
                "SUM(GROUP: {field: points, order: {points: ASC}, limit: 1, offset: 1})",
                json!(3),
                json!(7),
            ),
            per_kind(
                "AVG(GROUP: {field: points, order: {points: DESC}, limit: 2})",
                json!(7),
                json!(4.5),
            ),
            per_kind(
                "MIN(GROUP: {field: points, order: {points: DESC}, limit: 2})",
                json!(5),
                json!(2),
            ),
            per_kind(
                "MAX(GROUP: {field: points, order: {points: ASC}, limit: 2})",
                json!(3),
                json!(7),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order")]
fn an_aggregate_over_a_group_orders_by_a_field_it_does_not_select() {
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            per_kind(
                "SUM(GROUP: {field: points, order: {title: DESC}, limit: 1})",
                json!(4),
                json!(2),
            ),
            per_kind(
                "AVG(GROUP: {field: points, order: {title: DESC}, limit: 2})",
                json!(6.5),
                json!(4.5),
            ),
            per_kind(
                "SUM(GROUP: {field: points, order: [{kind: ASC}, {title: DESC}], limit: 1})",
                json!(4),
                json!(2),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order")]
fn an_aggregate_over_a_group_orders_by_the_field_an_alias_shadows() {
    let shadowed = |aggregate: &str| {
        query(
            &format!("query {{ Item(groupBy: [kind], filter: {{kind: {{_eq: \"bug\"}}}}) {{ title: kind x: {aggregate}(GROUP: {{field: points, order: {{title: DESC}}, limit: 1}}) }} }}"),
            json!({ "Item": [{ "title": "bug", "x": 4 }] }),
        )
    };
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            shadowed("SUM"),
            shadowed("AVG"),
            shadowed("MIN"),
            shadowed("MAX"),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order")]
fn aggregates_over_one_group_keep_their_own_order() {
    run(
        integration_test::scenario_id!(),
        None,
        vec![query(
            "query { Item(groupBy: [kind], filter: {kind: {_eq: \"bug\"}}) { most: SUM(GROUP: {field: points, order: {points: DESC}, limit: 1}) last: SUM(GROUP: {field: points, order: {title: DESC}, limit: 2}) all: SUM(GROUP: {field: points}) GROUP(order: {title: ASC}) { title } } }",
            json!({ "Item": [{
                "most": 9,
                "last": 13,
                "all": 21,
                "GROUP": [{ "title": "a" }, { "title": "b" }, { "title": "c" }, { "title": "d" }, { "title": "e" }],
            }] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order")]
fn groups_are_ordered_and_filtered_by_an_ordered_aggregate() {
    let most = "SUM(GROUP: {field: points, order: {points: DESC}, limit: 1})";
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            query(
                &format!("query {{ Item(groupBy: [kind], order: {{_alias: {{most: ASC}}}}) {{ kind most: {most} }} }}"),
                json!({ "Item": [{ "kind": "task", "most": 7 }, { "kind": "bug", "most": 9 }] }),
            ),
            query(
                &format!("query {{ Item(groupBy: [kind], filter: {{_alias: {{most: {{_gt: 8}}}}}}) {{ kind most: {most} }} }}"),
                json!({ "Item": [{ "kind": "bug", "most": 9 }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.nulls")]
fn an_average_over_a_group_leaves_out_documents_without_a_value_before_the_page() {
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            per_kind(
                "AVG(GROUP: {field: points, order: {points: ASC}, limit: 1})",
                json!(3),
                json!(2),
            ),
            per_kind(
                "AVG(GROUP: {field: points, order: {points: ASC}, limit: 2})",
                json!(3.5),
                json!(4.5),
            ),
            per_kind(
                "AVG(GROUP: {field: points, order: {title: ASC}, limit: 1, offset: 2})",
                json!(9),
                json!(0),
            ),
            per_kind(
                "AVG(GROUP: {field: points, limit: 1, offset: 2})",
                json!(9),
                json!(0),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.nulls")]
fn a_document_without_a_value_takes_a_place_in_the_page_of_a_sum() {
    run(
        integration_test::scenario_id!(),
        None,
        vec![
            per_kind(
                "SUM(GROUP: {field: points, order: {points: ASC}, limit: 1})",
                json!(0),
                json!(2),
            ),
            per_kind(
                "SUM(GROUP: {field: points, order: {points: ASC}, limit: 2})",
                json!(3),
                json!(9),
            ),
            per_kind(
                "MIN(GROUP: {field: points, order: {points: ASC}, limit: 1})",
                Value::Null,
                json!(2),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.group.aggregate.order-relation")]
fn an_order_by_a_related_document_is_refused() {
    let refused = |aggregate: &str| {
        Request {
        request: format!(
            "query {{ Item(groupBy: [kind]) {{ kind x: {aggregate}(GROUP: {{field: points, order: {{project: {{name: DESC}}}}, limit: 1}}) }} }}"
        )
        .into(),
        expected_error: Some(
            "an order by a field of a related document is not available in an aggregate over a GROUP".into(),
        ),
        ..Default::default()
    }
    };
    run(
        integration_test::scenario_id!(),
        Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        vec![
            refused("SUM"),
            refused("AVG"),
            refused("MIN"),
            refused("MAX"),
        ],
    );
}
