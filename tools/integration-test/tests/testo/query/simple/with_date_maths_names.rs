//! Names a collection already uses, and the places a date calculation is
//! refused instead of being dropped (`defra.query.date`, #4892).

use integration_test::actions::{NewNode, Request, SubscriptionRequest};
use integration_test::m;
use integration_test::scenario::{captures, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::with_date_maths::{doc, query, refused, run};
use super::with_date_maths_paths::{collection, execute, execute_streaming};

// Names.

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn collections_named_like_the_calculations_are_still_queried() {
    execute(
        integration_test::scenario_id!(),
        vec![
            collection("type EARLIEST { title: String at: DateTime } type LATEST { title: String at: DateTime }"),
            doc("EARLIEST", json!({ "title": "e", "at": "2026-11-01T00:00:00Z" }), "e").into(),
            doc("LATEST", json!({ "title": "l", "at": "2026-11-02T00:00:00Z" }), "l").into(),
        ],
        vec![
            query("query { EARLIEST { title } }", json!({ "EARLIEST": [{ "title": "e" }] })),
            query(
                "query { LATEST(filter: {title: {_eq: \"l\"}}) { title } }",
                json!({ "LATEST": [{ "title": "l" }] }),
            ),
            query(
                "query { EARLIEST(EARLIEST: {field: at}) }",
                json!({ "EARLIEST": "2026-11-01T00:00:00Z" }),
            ),
            query(
                r#"query { __type(name: "Query") { fields { name type { kind } } } }"#,
                json!({ "__type": { "fields": m::all(json!([
                    m::first_where("name", "EARLIEST", json!({ "name": "EARLIEST", "type": { "kind": "NON_NULL" } })),
                    m::first_where("name", "LATEST", json!({ "name": "LATEST", "type": { "kind": "NON_NULL" } })),
                ])) } }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_collection_named_like_a_calculation_is_subscribed_to() {
    execute_streaming(
        integration_test::scenario_id!(),
        vec![
            collection("type EARLIEST { title: String at: DateTime }"),
            SubscriptionRequest {
                subscription: "sub0".into(),
                request: Some("subscription { EARLIEST { title } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            doc(
                "EARLIEST",
                json!({ "title": "e", "at": "2026-11-01T00:00:00Z" }),
                "e",
            )
            .into(),
            SubscriptionRequest {
                subscription: "sub0".into(),
                expected_data: json!({
                    "events": [{ "data": { "EARLIEST": [{ "title": "e" }] } }],
                }),
                ..Default::default()
            }
            .into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn relations_named_like_the_calculations_keep_their_arguments() {
    execute(
        integration_test::scenario_id!(),
        vec![
            collection(
                "type Parent { name: String DURATION: [Child] @relation(name: \"d\") LATEST: [Child] @relation(name: \"l\") } type Child { title: String at: DateTime one: Parent @primary @relation(name: \"d\") two: Parent @primary @relation(name: \"l\") }",
            ),
            doc("Parent", json!({ "name": "p" }), "p").into(),
            doc("Child", json!({ "title": "a", "one": m::r("p"), "two": m::r("p") }), "a").into(),
            doc("Child", json!({ "title": "b", "one": m::r("p"), "two": m::r("p") }), "b").into(),
        ],
        vec![query(
            "query { Parent { DURATION(order: {title: DESC}, limit: 1) { title } LATEST(filter: {title: {_eq: \"a\"}}) { title } } }",
            json!({ "Parent": [{ "DURATION": [{ "title": "b" }], "LATEST": [{ "title": "a" }] }] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_collection_named_duration_unit_keeps_its_type() {
    execute(
        integration_test::scenario_id!(),
        vec![
            collection(
                "type DurationUnit { name: String } type WorkItem { title: String at: DateTime }",
            ),
            doc("DurationUnit", json!({ "name": "u" }), "u").into(),
        ],
        vec![
            query(
                "query { DurationUnit { name } }",
                json!({ "DurationUnit": [{ "name": "u" }] }),
            ),
            query(
                r#"query { own: __type(name: "DurationUnit") { kind } unit: __type(name: "DurationUnit_") { kind } }"#,
                json!({ "own": { "kind": "OBJECT" }, "unit": { "kind": "ENUM" } }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_group_calculation_reads_a_date_field_named_like_the_other() {
    execute(
        integration_test::scenario_id!(),
        vec![
            collection("type Odd { kind: String EARLIEST: DateTime }"),
            doc(
                "Odd",
                json!({ "kind": "k", "EARLIEST": "2026-11-01T00:00:00Z" }),
                "o1",
            )
            .into(),
            doc(
                "Odd",
                json!({ "kind": "k", "EARLIEST": "2026-11-05T00:00:00Z" }),
                "o2",
            )
            .into(),
        ],
        vec![query(
            "query { Odd(groupBy: [kind]) { kind last: LATEST(GROUP: {field: EARLIEST}) } }",
            json!({ "Odd": [{ "kind": "k", "last": "2026-11-05T00:00:00Z" }] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_group_aggregate_orders_by_the_field_an_alias_shadows() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            "query { WorkItem(groupBy: [kind], filter: {kind: {_eq: \"bug\"}}) { title: kind first: EARLIEST(GROUP: {field: closedAt, order: {title: ASC}, limit: 1}) last: EARLIEST(GROUP: {field: closedAt, order: {title: DESC}, limit: 1}) } }",
            json!({ "WorkItem": [{ "title": "bug", "first": "2026-11-03T12:00:00Z", "last": "2026-11-02T00:00:00Z" }] }),
        )],
    );
}

// Refusals.

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_part_of_the_groups_of_a_group_is_refused() {
    let error = "a filter, order, limit or offset is not available in a date calculation over the groups of a GROUP";
    let inner = |aggregate: &str| {
        refused(
            &format!("query {{ WorkItem(groupBy: [kind]) {{ kind GROUP(groupBy: [title]) {{ title x: {aggregate} }} }} }}"),
            error,
        )
    };
    run(
        integration_test::scenario_id!(),
        vec![
            inner("EARLIEST(GROUP: {field: closedAt, filter: {title: {_eq: \"missing\"}}})"),
            inner("LATEST(GROUP: {field: closedAt, order: {title: ASC}})"),
            inner("SUM(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}, limit: 1})"),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn a_number_is_not_calculated_from_an_inner_date() {
    run(
        integration_test::scenario_id!(),
        vec![refused(
            "query { WorkItem(groupBy: [kind]) { kind bad: SUM(GROUP: {field: first}) GROUP(groupBy: [title]) { title first: EARLIEST(GROUP: {field: closedAt}) } } }",
            "In field \"field\": Expected type \"WorkItemNumericFieldsArg\", found first.",
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn commits_refuse_the_date_calculations() {
    let duration = "Cannot query field \"DURATION\" on type \"Commit\".";
    run(
        integration_test::scenario_id!(),
        vec![
            refused("query { _commits { cid d: DURATION(from: UTC_NOW, to: UTC_NOW, unit: SECONDS) } }", duration),
            refused("query { _commits { cid links { d: DURATION(from: UTC_NOW, to: UTC_NOW, unit: SECONDS) } } }", duration),
            refused("query { WorkItem { _version { cid d: DURATION(from: UTC_NOW, to: UTC_NOW, unit: SECONDS) } } }", duration),
            refused(
                "query { _commits { cid first: EARLIEST(height: {}) } }",
                "Cannot query field \"EARLIEST\" on type \"Commit\".",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_version_refuses_a_nested_filter_and_an_order_on_a_duration() {
    let mut first = query(
        "query { WorkItem(filter: {title: {_eq: \"a\"}}) { _version { cid } } }",
        Value::Null,
    );
    first.expected_data = json!({ "WorkItem": [{ "_version": [{ "cid": m::cid() }] }] });
    first.common.capture = captures([("cid", "/data/WorkItem/0/_version/0/cid")]);
    let at = |argument: &str, error: &str| Request {
        request: Text::concat([
            Text::from("query { WorkItem(cid: \""),
            Text::reference("cid"),
            Text::from(format!(
                "\", {argument}) {{ d: DURATION(from: createdAt, to: closedAt, unit: DAYS) }} }}"
            )),
        ]),
        expected_error: Some(error.into()),
        ..Default::default()
    };
    run(
        integration_test::scenario_id!(),
        vec![
            first,
            at(
                "filter: {_and: [{_alias: {d: {_gt: 1}}}]}",
                "a filter on a duration is not available in a query at a commit",
            ),
            at(
                "order: {_alias: {d: DESC}}",
                "an order by a duration is not available in a query at a commit",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_mutation_has_its_duration_whatever_the_id_is_called() {
    let update = |selection: &str| {
        format!("mutation {{ update_WorkItem(filter: {{title: {{_eq: \"a\"}}}}, input: {{points: 4}}) {{ {selection} }} }}")
    };
    let duration = "DURATION(from: createdAt, to: closedAt, unit: DAYS)";
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &update(&format!("id: _docID d: {duration}")),
                json!({ "update_WorkItem": [{ "id": m::r("a"), "d": 2.5 }] }),
            ),
            query(
                &update(&format!("_docID: {duration}")),
                json!({ "update_WorkItem": [{ "_docID": 2.5 }] }),
            ),
        ],
    );
}

/// The app refuses to read the document back, so its dates can't be
/// calculated. Creating the same document again works only when the refused
/// request wrote nothing: its ID comes from its content.
#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_mutation_whose_result_is_not_readable_is_refused_and_writes_nothing() {
    let add = |selection: &str| {
        format!("mutation {{ add_Secret(input: {{title: \"s\", at: \"2026-11-01T00:00:00Z\"}}) {{ title {selection} }} }}")
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(vec![
            NewNode {
                refuse_reads: Some("Secret".into()),
                ..Default::default()
            }
            .into(),
            collection("type Secret { title: String at: DateTime }"),
            refused(
                &add("d: DURATION(from: at, to: UTC_NOW, unit: DAYS)"),
                "the result of the mutation can't be read back to calculate its dates",
            )
            .into(),
            query(&add(""), json!({ "add_Secret": [{ "title": "s" }] })).into(),
        ])
    }
    .execute();
}
