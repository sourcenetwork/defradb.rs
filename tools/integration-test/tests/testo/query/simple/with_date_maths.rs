//! A query measures the time between two dates of a document and finds the
//! earliest and latest date of a set of documents (`defra.query.date`, #4892).
//! Go has neither, so every case runs against the Rust clients only.

use integration_test::actions::{Actions, AddCollection, AddDACPolicy, AddDoc, AddView, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

pub(super) const SDL: &str = r#"
    type Project { name: String items: [WorkItem] }
    type WorkItem {
        title: String
        kind: String
        points: Int
        createdAt: DateTime
        closedAt: DateTime
        project: Project
    }
"#;

pub(super) const RUST_CLIENTS: &[ClientType] =
    &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

pub(super) fn doc(collection: &str, doc_map: Value, capture: &str) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc_map),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The three work items of the requirements: `a` and `b` of project `p1`, `c`
/// of `p2`.
pub(super) fn seeded() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        doc("Project", json!({ "name": "p1" }), "p1").into(),
        doc("Project", json!({ "name": "p2" }), "p2").into(),
        doc(
            "WorkItem",
            json!({
                "title": "a", "kind": "bug", "points": 3, "project": m::r("p1"),
                "createdAt": "2026-11-01T00:00:00Z", "closedAt": "2026-11-03T12:00:00Z",
            }),
            "a",
        )
        .into(),
        doc(
            "WorkItem",
            json!({
                "title": "b", "kind": "bug", "points": 5, "project": m::r("p1"),
                "createdAt": "2026-11-01T02:00:00+02:00", "closedAt": "2026-11-02T00:00:00Z",
            }),
            "b",
        )
        .into(),
        doc(
            "WorkItem",
            json!({
                "title": "c", "kind": "task", "points": 8, "project": m::r("p2"),
                "createdAt": "2026-11-05T00:00:00Z",
            }),
            "c",
        )
        .into(),
    ]
}

pub(super) fn run(id: &'static str, requests: Vec<Request>) {
    let mut actions = seeded();
    for request in requests {
        actions.push(request.into());
    }
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

pub(super) fn query(request: &str, expected: Value) -> Request {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
}

pub(super) fn refused(request: &str, error: &str) -> Request {
    Request {
        request: request.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
}

pub(super) fn days(title: &str, value: Value) -> Value {
    json!({ "title": title, "days": value })
}

pub(super) const DAYS: &str = "days: DURATION(from: createdAt, to: closedAt, unit: DAYS)";

#[test]
#[mantra_macros::req_test("defra.query.date.duration.value")]
fn a_duration_is_a_float_or_null() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            &format!("query {{ WorkItem(order: {{title: ASC}}) {{ title {DAYS} }} }}"),
            json!({ "WorkItem": [days("a", json!(2.5)), days("b", json!(1)), days("c", Value::Null)] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.moments")]
fn a_duration_in_each_unit() {
    let unit = |unit: &str, a: Value, b: Value| {
        query(
            &format!(
                "query {{ WorkItem(filter: {{kind: {{_eq: \"bug\"}}}}, order: {{title: ASC}}) {{ title days: DURATION(from: createdAt, to: closedAt, unit: {unit}) }} }}"
            ),
            json!({ "WorkItem": [days("a", a), days("b", b)] }),
        )
    };
    run(
        integration_test::scenario_id!(),
        vec![
            unit("HOURS", json!(60), json!(24)),
            unit("MINUTES", json!(3600), json!(1440)),
            unit("SECONDS", json!(216000), json!(86400)),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.moments")]
fn a_duration_is_negative_when_to_is_earlier() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            "query { WorkItem(filter: {title: {_eq: \"a\"}}) { days: DURATION(from: closedAt, to: createdAt, unit: DAYS) } }",
            json!({ "WorkItem": [{ "days": -2.5 }] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.moments")]
fn a_duration_counts_fractions_of_a_second_and_offsets() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Span { opened: DateTime closed: DateTime }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Span".into(),
                doc_map: Some(json!({
                    "opened": "2026-11-01T00:00:00.25Z",
                    "closed": "2026-11-01T02:00:01+02:00",
                })),
                ..Default::default()
            }
            .into(),
            query(
                "query { Span { s: DURATION(from: opened, to: closed, unit: SECONDS) } }",
                json!({ "Span": [{ "s": 0.75 }] }),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.now")]
fn utc_now_is_one_moment_in_a_request() {
    let age = "DURATION(from: createdAt, to: UTC_NOW, unit: SECONDS)";
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ WorkItem(filter: {{title: {{_neq: \"c\"}}}}, order: {{title: ASC}}) {{ x: {age} y: {age} }} }}"),
                json!({ "WorkItem": [
                    { "x": m::same("age"), "y": m::same("age") },
                    { "x": m::same("age"), "y": m::same("age") },
                ] }),
            ),
            query(
                &format!("query {{ a: WorkItem(filter: {{title: {{_eq: \"a\"}}}}) {{ x: {age} }} b: WorkItem(filter: {{title: {{_eq: \"b\"}}}}) {{ x: {age} }} p: Project(filter: {{name: {{_eq: \"p1\"}}}}) {{ items(filter: {{title: {{_eq: \"a\"}}}}) {{ x: {age} }} }} }}"),
                json!({
                    "a": [{ "x": m::same("moment") }],
                    "b": [{ "x": m::same("moment") }],
                    "p": [{ "items": [{ "x": m::same("moment") }] }],
                }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.now")]
fn utc_now_is_the_request_time_even_for_a_field_of_that_name() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Event { UTC_NOW: DateTime at: DateTime }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Event".into(),
                doc_map: Some(json!({
                    "UTC_NOW": "2000-01-01T00:00:00Z",
                    "at": "2000-01-01T00:00:00Z",
                })),
                ..Default::default()
            }
            .into(),
            query(
                "query { Event { age: DURATION(from: at, to: UTC_NOW, unit: DAYS) } }",
                json!({ "Event": [{ "age": m::at_least(9000) }] }),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.filter_order")]
fn a_duration_is_filtered_through_its_alias() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ WorkItem(filter: {{_alias: {{days: {{_gt: 2}}}}}}) {{ title {DAYS} }} }}"),
                json!({ "WorkItem": [days("a", json!(2.5))] }),
            ),
            query(
                &format!("query {{ WorkItem(filter: {{_alias: {{days: {{_lt: 10}}}}}}, order: {{title: ASC}}) {{ title {DAYS} }} }}"),
                json!({ "WorkItem": [days("a", json!(2.5)), days("b", json!(1))] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.filter_order")]
fn a_duration_is_ordered_with_null_first_and_limited_after() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ WorkItem(order: {{_alias: {{days: ASC}}}}) {{ title {DAYS} }} }}"),
                json!({ "WorkItem": [days("c", Value::Null), days("b", json!(1)), days("a", json!(2.5))] }),
            ),
            query(
                &format!("query {{ WorkItem(order: {{_alias: {{days: ASC}}}}, limit: 2) {{ title {DAYS} }} }}"),
                json!({ "WorkItem": [days("c", Value::Null), days("b", json!(1))] }),
            ),
            query(
                &format!("query {{ WorkItem(filter: {{_alias: {{days: {{_geq: 0}}}}}}, order: {{_alias: {{days: DESC}}}}, limit: 1) {{ title {DAYS} }} }}"),
                json!({ "WorkItem": [days("a", json!(2.5))] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.invalid")]
fn a_duration_that_names_no_date_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                "query { WorkItem { d: DURATION(from: createdAt, to: title, unit: DAYS) } }",
                "Argument \"to\" has invalid value title.\nExpected type \"WorkItemDurationArg\", found title.",
            ),
            refused(
                "query { WorkItem { d: DURATION(from: createdAt, to: closedAt, unit: MONTHS) } }",
                "Argument \"unit\" has invalid value MONTHS.\nExpected type \"DurationUnit\", found MONTHS.",
            ),
            refused(
                "query { WorkItem { d: DURATION(from: createdAt, to: closedAt) } }",
                "Field \"DURATION\" argument \"unit\" of type \"DurationUnit!\" is required but not provided.",
            ),
        ],
    );
}

pub(super) fn aggregate(name: &str, filter: &str) -> String {
    format!(
        "query {{ {name}(WorkItem: {{duration: {{from: createdAt, to: closedAt, unit: DAYS}}{filter}}}) }}"
    )
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.top_level")]
fn a_duration_is_aggregated_over_a_collection() {
    let bugs = ", filter: {kind: {_eq: \"bug\"}}";
    run(
        integration_test::scenario_id!(),
        vec![
            query(&aggregate("AVG", bugs), json!({ "AVG": 1.75 })),
            query(&aggregate("SUM", bugs), json!({ "SUM": 3.5 })),
            query(&aggregate("MIN", bugs), json!({ "MIN": 1 })),
            query(&aggregate("MAX", bugs), json!({ "MAX": 2.5 })),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.top_level")]
fn an_aggregate_of_a_duration_reads_the_documents_the_selector_chooses() {
    let page = |extra: &str| {
        aggregate(
            "AVG",
            &format!(", filter: {{kind: {{_eq: \"bug\"}}}}, order: {{title: ASC}}{extra}"),
        )
    };
    run(
        integration_test::scenario_id!(),
        vec![
            query(&page(", limit: 1"), json!({ "AVG": 2.5 })),
            query(&page(", limit: 1, offset: 1"), json!({ "AVG": 1 })),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_duration_is_aggregated_over_a_group() {
    let group = "WorkItem(groupBy: [kind]) { kind days: AVG(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) }";
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ {group} }}"),
                json!({ "WorkItem": m::unordered(json!([
                    { "kind": "bug", "days": 1.75 },
                    { "kind": "task", "days": 0 },
                ])) }),
            ),
            query(
                "query { WorkItem(groupBy: [kind], filter: {_alias: {days: {_gt: 1}}}) { kind days: AVG(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) } }",
                json!({ "WorkItem": [{ "kind": "bug", "days": 1.75 }] }),
            ),
            query(
                "query { WorkItem(groupBy: [kind], order: {_alias: {days: DESC}}) { kind days: AVG(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) } }",
                json!({ "WorkItem": [{ "kind": "bug", "days": 1.75 }, { "kind": "task", "days": 0 }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.relation")]
fn a_duration_is_aggregated_over_a_relation() {
    let items = |name: &str| {
        format!("{name}(items: {{duration: {{from: createdAt, to: closedAt, unit: DAYS}}}})")
    };
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ Project(order: {{name: ASC}}) {{ name days: {} }} }}", items("AVG")),
                json!({ "Project": [{ "name": "p1", "days": 1.75 }, { "name": "p2", "days": 0 }] }),
            ),
            query(
                &format!(
                    "query {{ Project(order: {{name: ASC}}) {{ name lo: {} hi: {} total: {} }} }}",
                    items("MIN"),
                    items("MAX"),
                    items("SUM")
                ),
                json!({ "Project": [
                    { "name": "p1", "lo": 1, "hi": 2.5, "total": 3.5 },
                    { "name": "p2", "lo": Value::Null, "hi": Value::Null, "total": 0 },
                ] }),
            ),
            query(
                &format!(
                    "query {{ Project(order: {{name: ASC}}) {{ name items(order: {{title: ASC}}) {{ title }} days: {} }} }}",
                    items("AVG")
                ),
                json!({ "Project": [
                    { "name": "p1", "items": [{ "title": "a" }, { "title": "b" }], "days": 1.75 },
                    { "name": "p2", "items": [{ "title": "c" }], "days": 0 },
                ] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.nulls")]
fn a_null_duration_counts_neither_in_the_total_nor_the_count() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(&aggregate("AVG", ""), json!({ "AVG": 1.75 })),
            query(&aggregate("SUM", ""), json!({ "SUM": 3.5 })),
            query(&aggregate("MIN", ""), json!({ "MIN": 1 })),
            query(&aggregate("MAX", ""), json!({ "MAX": 2.5 })),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.nulls")]
fn an_aggregate_of_a_duration_over_no_documents() {
    let none = ", filter: {kind: {_eq: \"none\"}}";
    run(
        integration_test::scenario_id!(),
        vec![
            query(&aggregate("AVG", none), json!({ "AVG": 0 })),
            query(&aggregate("SUM", none), json!({ "SUM": 0 })),
            query(&aggregate("MIN", none), json!({ "MIN": Value::Null })),
            query(&aggregate("MAX", none), json!({ "MAX": Value::Null })),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.invalid")]
fn an_aggregate_takes_a_field_or_a_duration() {
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                "query { AVG(WorkItem: {field: points, duration: {from: createdAt, to: closedAt, unit: DAYS}}) }",
                "aggregate takes either field or duration, not both. Target: WorkItem",
            ),
            refused(
                "query { AVG(WorkItem: {filter: {kind: {_eq: \"bug\"}}}) }",
                "In field \"field\": Expected \"WorkItemNumericFieldsArg!\", found null.",
            ),
            refused(
                "query { AVG(WorkItem: {duration: {from: createdAt, to: title, unit: DAYS}}) }",
                "Argument \"WorkItem\" has invalid value {duration: {from: createdAt, to: title, unit: DAYS}}.\nIn field \"duration\": In field \"to\": Expected type \"WorkItemDurationArg\", found title.",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn the_earliest_and_latest_date_of_a_collection() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                "query { EARLIEST(WorkItem: {field: closedAt}) }",
                json!({ "EARLIEST": "2026-11-02T00:00:00Z" }),
            ),
            query(
                "query { LATEST(WorkItem: {field: closedAt}) }",
                json!({ "LATEST": "2026-11-03T12:00:00Z" }),
            ),
            query(
                "query { e: EARLIEST(WorkItem: {field: closedAt, filter: {kind: {_eq: \"task\"}}}) }",
                json!({ "e": Value::Null }),
            ),
            query(
                "query { l: LATEST(WorkItem: {field: closedAt, order: {title: ASC}, limit: 1, offset: 1}) }",
                json!({ "l": "2026-11-02T00:00:00Z" }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn the_earliest_and_latest_date_of_a_group_and_a_relation() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                "query { WorkItem(groupBy: [kind]) { kind first: EARLIEST(GROUP: {field: closedAt}) last: LATEST(GROUP: {field: closedAt}) } }",
                json!({ "WorkItem": m::unordered(json!([
                    { "kind": "bug", "first": "2026-11-02T00:00:00Z", "last": "2026-11-03T12:00:00Z" },
                    { "kind": "task", "first": Value::Null, "last": Value::Null },
                ])) }),
            ),
            query(
                "query { Project(order: {name: ASC}) { name first: EARLIEST(items: {field: closedAt}) last: LATEST(items: {field: closedAt}) } }",
                json!({ "Project": [
                    { "name": "p1", "first": "2026-11-02T00:00:00Z", "last": "2026-11-03T12:00:00Z" },
                    { "name": "p2", "first": Value::Null, "last": Value::Null },
                ] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn a_date_extreme_of_a_field_that_is_no_date_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![refused(
            "query { EARLIEST(WorkItem: {field: title}) }",
            "Argument \"WorkItem\" has invalid value {field: title}.\nIn field \"field\": Expected type \"WorkItemDateFieldsArg\", found title.",
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn equal_moments_written_differently_give_the_text_that_sorts_first() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Stamp { at: DateTime }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Stamp".into(),
                doc_map: Some(json!({ "at": "2026-11-01T02:00:00+02:00" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Stamp".into(),
                doc_map: Some(json!({ "at": "2026-11-01T00:00:00Z" })),
                ..Default::default()
            }
            .into(),
            query(
                "query { e: EARLIEST(Stamp: {field: at}) l: LATEST(Stamp: {field: at}) }",
                json!({ "e": "2026-11-01T00:00:00Z", "l": "2026-11-01T00:00:00Z" }),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_field_named_like_a_calculation_stays_a_field() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Odd { DURATION: Int EARLIEST: String LATEST: String at: DateTime }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Odd".into(),
                doc_map: Some(json!({
                    "DURATION": 5, "EARLIEST": "x", "LATEST": "y", "at": "2026-11-01T00:00:00Z",
                })),
                ..Default::default()
            }
            .into(),
            query(
                "query { Odd { DURATION EARLIEST LATEST } }",
                json!({ "Odd": [{ "DURATION": 5, "EARLIEST": "x", "LATEST": "y" }] }),
            )
            .into(),
            query(
                r#"query { __type(name: "Odd") { fields { name type { name } } } }"#,
                json!({ "__type": { "fields": m::all(json!([
                    m::first_where("name", "DURATION", json!({ "name": "DURATION", "type": { "name": "Int" } })),
                    m::first_where("name", "EARLIEST", json!({ "name": "EARLIEST", "type": { "name": "String" } })),
                    m::first_where("name", "LATEST", json!({ "name": "LATEST", "type": { "name": "String" } })),
                ])) } }),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.date.introspection")]
fn the_date_calculations_are_in_the_schema() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            r#"query {
                item: __type(name: "WorkItem") { fields { name type { name } args { name type { kind name ofType { name } } } } }
                dates: __type(name: "WorkItemDateFieldsArg") { kind enumValues { name } }
                ends: __type(name: "WorkItemDurationArg") { kind enumValues { name } }
                unit: __type(name: "DurationUnit") { kind enumValues { name } }
                numeric: __type(name: "WorkItem__NumericSelector") { inputFields { name type { kind name } } }
            }"#,
            json!({
                "item": { "fields": m::all(json!([
                    m::first_where("name", "DURATION", json!({
                        "name": "DURATION",
                        "type": { "name": "Float" },
                        "args": m::unordered(json!([
                            { "name": "from", "type": { "kind": "NON_NULL", "name": Value::Null, "ofType": { "name": "WorkItemDurationArg" } } },
                            { "name": "to", "type": { "kind": "NON_NULL", "name": Value::Null, "ofType": { "name": "WorkItemDurationArg" } } },
                            { "name": "unit", "type": { "kind": "NON_NULL", "name": Value::Null, "ofType": { "name": "DurationUnit" } } },
                        ])),
                    })),
                    m::first_where("name", "EARLIEST", json!({ "name": "EARLIEST", "type": { "name": "DateTime" }, "args": m::contains(json!([
                        { "name": "GROUP", "type": { "kind": "INPUT_OBJECT", "name": "WorkItem__DateSelector", "ofType": Value::Null } },
                    ])) })),
                    m::first_where("name", "LATEST", json!({ "name": "LATEST", "type": { "name": "DateTime" }, "args": m::contains(json!([
                        { "name": "GROUP", "type": { "kind": "INPUT_OBJECT", "name": "WorkItem__DateSelector", "ofType": Value::Null } },
                    ])) })),
                ])) },
                "dates": { "kind": "ENUM", "enumValues": m::unordered(json!([{ "name": "createdAt" }, { "name": "closedAt" }])) },
                "ends": { "kind": "ENUM", "enumValues": m::unordered(json!([{ "name": "createdAt" }, { "name": "closedAt" }, { "name": "UTC_NOW" }])) },
                "unit": { "kind": "ENUM", "enumValues": m::unordered(json!([
                    { "name": "SECONDS" }, { "name": "MINUTES" }, { "name": "HOURS" }, { "name": "DAYS" },
                ])) },
                "numeric": { "inputFields": m::all(json!([
                    m::first_where("name", "field", json!({ "name": "field", "type": { "kind": "ENUM", "name": "WorkItemNumericFieldsArg" } })),
                    m::first_where("name", "duration", json!({ "name": "duration", "type": { "kind": "INPUT_OBJECT", "name": "WorkItem__DurationSelector" } })),
                ])) },
            }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.introspection")]
fn a_collection_without_a_date_keeps_its_schema() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Plain { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            query(
                r#"query {
                    plain: __type(name: "Plain") { fields { name } }
                    dates: __type(name: "PlainDateFieldsArg") { name }
                    unit: __type(name: "DurationUnit") { name }
                    numeric: __type(name: "Plain__NumericSelector") { inputFields { name type { kind } } }
                }"#,
                json!({
                    "plain": { "fields": m::all(json!([
                        m::not(m::contains(json!([{ "name": "DURATION" }]))),
                        m::not(m::contains(json!([{ "name": "EARLIEST" }]))),
                        m::not(m::contains(json!([{ "name": "LATEST" }]))),
                    ])) },
                    "dates": Value::Null,
                    "unit": Value::Null,
                    "numeric": { "inputFields": m::all(json!([
                        m::first_where("name", "field", json!({ "name": "field", "type": { "kind": "NON_NULL" } })),
                    ])) },
                }),
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

pub(super) const POLICY: &str = r#"
description: A Policy
name: test
resources:
- name: items
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - name: reader
    types:
    - actor
- name: projects
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - name: reader
    types:
    - actor
"#;

/// `a` and `c` are private to identity 1; `b`, the project and its items' project
/// are public, so identity 2 may read only `b`.
pub(super) fn run_private(id: &'static str, requests: Vec<Request>) {
    let policy = |resource: &str| {
        Text::concat([
            Text::from("@policy(id: \""),
            Text::reference("policy0"),
            Text::from(format!("\", resource: \"{resource}\")")),
        ])
    };
    let private = |capture: &str| Common {
        identity_seed: Some(1),
        retry: true,
        capture: captures([(capture, "/docID")]),
        ..Default::default()
    };
    let public = |capture: &str| Common {
        retry: true,
        capture: captures([(capture, "/docID")]),
        ..Default::default()
    };
    let item = |title: &str, kind: &str, created: &str, closed: Option<&str>, common: Common| {
        let mut doc_map = json!({
            "title": title, "kind": kind, "createdAt": created, "project": m::r("p1"),
        });
        if let Some(closed) = closed {
            doc_map["closedAt"] = json!(closed);
        }
        AddDoc {
            collection: "WorkItem".into(),
            doc_map: Some(doc_map),
            common,
            ..Default::default()
        }
    };
    let mut actions = vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy0", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Project "),
                policy("projects"),
                Text::from(" { name: String items: [WorkItem] } type WorkItem "),
                policy("items"),
                Text::from(
                    " { title: String kind: String createdAt: DateTime closedAt: DateTime project: Project }",
                ),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Project".into(),
            doc_map: Some(json!({ "name": "p1" })),
            common: public("p1"),
            ..Default::default()
        }
        .into(),
        item(
            "a",
            "bug",
            "2026-11-01T00:00:00Z",
            Some("2026-11-03T12:00:00Z"),
            private("a"),
        )
        .into(),
        item(
            "b",
            "bug",
            "2026-11-01T02:00:00+02:00",
            Some("2026-11-02T00:00:00Z"),
            public("b"),
        )
        .into(),
        item("c", "task", "2026-11-05T00:00:00Z", None, private("c")).into(),
    ];
    for request in requests {
        actions.push(request.into());
    }
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

pub(super) fn as_reader(mut request: Request) -> Request {
    request.common.identity_seed = Some(2);
    request
}

pub(super) const DURATION: &str = "duration: {from: createdAt, to: closedAt, unit: DAYS}";

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.access")]
fn a_duration_aggregate_covers_only_the_documents_the_reader_may_read() {
    run_private(
        integration_test::scenario_id!(),
        vec![
            as_reader(query(
                &format!("query {{ AVG(WorkItem: {{{DURATION}}}) }}"),
                json!({ "AVG": 1 }),
            )),
            as_reader(query(
                &format!("query {{ s: SUM(WorkItem: {{{DURATION}}}) hi: MAX(WorkItem: {{{DURATION}}}) }}"),
                json!({ "s": 1, "hi": 1 }),
            )),
            as_reader(query(
                &format!("query {{ WorkItem(groupBy: [kind]) {{ kind days: AVG(GROUP: {{{DURATION}}}) }} }}"),
                json!({ "WorkItem": [{ "kind": "bug", "days": 1 }] }),
            )),
            as_reader(query(
                &format!("query {{ Project {{ name days: AVG(items: {{{DURATION}}}) }} }}"),
                json!({ "Project": [{ "name": "p1", "days": 1 }] }),
            )),
            Request {
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..query(
                    &format!("query {{ AVG(WorkItem: {{{DURATION}}}) }}"),
                    json!({ "AVG": 1.75 }),
                )
            },
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.access")]
fn the_earliest_and_latest_cover_only_the_documents_the_reader_may_read() {
    run_private(
        integration_test::scenario_id!(),
        vec![
            as_reader(query(
                "query { e: EARLIEST(WorkItem: {field: closedAt}) l: LATEST(WorkItem: {field: closedAt}) }",
                json!({ "e": "2026-11-02T00:00:00Z", "l": "2026-11-02T00:00:00Z" }),
            )),
            as_reader(query(
                "query { WorkItem(groupBy: [kind]) { kind l: LATEST(GROUP: {field: closedAt}) } }",
                json!({ "WorkItem": [{ "kind": "bug", "l": "2026-11-02T00:00:00Z" }] }),
            )),
            as_reader(query(
                "query { Project { name l: LATEST(items: {field: closedAt}) } }",
                json!({ "Project": [{ "name": "p1", "l": "2026-11-02T00:00:00Z" }] }),
            )),
            as_reader(query(
                "query { WorkItem { title days: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }",
                json!({ "WorkItem": [{ "title": "b", "days": 1 }] }),
            )),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.relation")]
fn a_duration_is_selected_on_the_documents_of_a_relation() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            "query { Project(order: {name: ASC}) { name items(order: {title: ASC}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
            json!({ "Project": [
                { "name": "p1", "items": [{ "title": "a", "d": 2.5 }, { "title": "b", "d": 1 }] },
                { "name": "p2", "items": [{ "title": "c", "d": Value::Null }] },
            ] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.group")]
fn a_duration_inside_a_group_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![refused(
            "query { WorkItem(groupBy: [kind]) { kind GROUP { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
            "DURATION is not available inside GROUP: aggregate it",
        )],
    );
}

pub(super) fn run_view(id: &'static str, view: &str, sdl: &str, request: Request) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            doc("Project", json!({ "name": "p1" }), "p1").into(),
            doc(
                "WorkItem",
                json!({
                    "title": "a", "kind": "bug", "project": m::r("p1"),
                    "createdAt": "2026-11-01T00:00:00Z", "closedAt": "2026-11-03T12:00:00Z",
                }),
                "a",
            )
            .into(),
            doc(
                "WorkItem",
                json!({
                    "title": "c", "kind": "task", "project": m::r("p1"),
                    "createdAt": "2026-11-05T00:00:00Z",
                }),
                "c",
            )
            .into(),
            AddView {
                query: view.into(),
                sdl: sdl.into(),
                ..Default::default()
            }
            .into(),
            request.into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.date.view")]
fn a_view_keeps_a_duration() {
    run_view(
        integration_test::scenario_id!(),
        "WorkItem { title days: DURATION(from: createdAt, to: closedAt, unit: DAYS) }",
        "type ItemAge { title: String days: Float }",
        query(
            "query { ItemAge(order: {title: ASC}) { title days } }",
            json!({ "ItemAge": [days("a", json!(2.5)), days("c", Value::Null)] }),
        ),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.view")]
fn a_view_keeps_an_aggregate_of_a_duration_and_a_date_extreme() {
    run_view(
        integration_test::scenario_id!(),
        "Project { name days: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) last: LATEST(items: {field: closedAt}) }",
        "type ProjectAge { name: String days: Float last: DateTime }",
        query(
            "query { ProjectAge { name days last } }",
            json!({ "ProjectAge": [{ "name": "p1", "days": 2.5, "last": "2026-11-03T12:00:00Z" }] }),
        ),
    );
}

/// `x1` has no end, `x2` lasts a day and `x3` three, in the order of their names.
pub(super) fn run_with_a_null_first(id: &'static str, requests: Vec<Request>) {
    let thing = |name: &str, end: Option<&str>, capture: &str| {
        let mut doc_map = json!({
            "name": name, "grp": "g", "box": m::r("b"), "start": "2026-11-01T00:00:00Z",
        });
        if let Some(end) = end {
            doc_map["end"] = json!(end);
        }
        doc("Thing", doc_map, capture)
    };
    let mut actions = vec![
        AddCollection {
            sdl: "type Box { name: String things: [Thing] } type Thing { name: String grp: String start: DateTime end: DateTime box: Box }".into(),
            ..Default::default()
        }
        .into(),
        doc("Box", json!({ "name": "b" }), "b").into(),
        thing("x1", None, "t1").into(),
        thing("x2", Some("2026-11-02T00:00:00Z"), "t2").into(),
        thing("x3", Some("2026-11-04T00:00:00Z"), "t3").into(),
    ];
    for request in requests {
        actions.push(request.into());
    }
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

pub(super) const SPAN: &str = "duration: {from: start, to: end, unit: DAYS}";

/// A limit chooses documents, and a null duration or date is a document it
/// chooses, as a null `field` is on every path of an aggregate of a field,
/// except that the average of a relation leaves nulls out before the limit.
#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.nulls")]
fn a_limit_counts_a_null_duration_as_a_document() {
    let first = "order: {name: ASC}, limit: 1";
    let relation = |agg: &str, target: &str| {
        query(
            &format!("query {{ Box {{ r: {agg}(things: {{{target}, {first}}}) }} }}"),
            Value::Null,
        )
    };
    let with = |mut request: Request, expected: Value| {
        request.expected_data = expected;
        request
    };
    run_with_a_null_first(
        integration_test::scenario_id!(),
        vec![
            with(relation("AVG", SPAN), json!({ "Box": [{ "r": 1 }] })),
            with(relation("SUM", SPAN), json!({ "Box": [{ "r": 0 }] })),
            with(relation("MIN", SPAN), json!({ "Box": [{ "r": Value::Null }] })),
            with(relation("MAX", SPAN), json!({ "Box": [{ "r": Value::Null }] })),
            with(
                relation("EARLIEST", "field: end"),
                json!({ "Box": [{ "r": Value::Null }] }),
            ),
            with(
                relation("LATEST", "field: end"),
                json!({ "Box": [{ "r": Value::Null }] }),
            ),
            query(
                &format!("query {{ Thing(groupBy: [grp]) {{ grp avg: AVG(GROUP: {{{SPAN}, {first}}}) min: MIN(GROUP: {{{SPAN}, {first}}}) first: EARLIEST(GROUP: {{field: end, {first}}}) }} }}"),
                json!({ "Thing": [{ "grp": "g", "avg": 0, "min": Value::Null, "first": Value::Null }] }),
            ),
            query(
                &format!("query {{ avg: AVG(Thing: {{{SPAN}, {first}}}) first: EARLIEST(Thing: {{field: end, {first}}}) }}"),
                json!({ "avg": 0, "first": Value::Null }),
            ),
            query(
                &format!("query {{ avg: AVG(Thing: {{{SPAN}, order: {{name: ASC}}, limit: 1, offset: 1}}) last: LATEST(Thing: {{field: end, order: {{name: ASC}}, limit: 1, offset: 1}}) }}"),
                json!({ "avg": 1, "last": "2026-11-02T00:00:00Z" }),
            ),
        ],
    );
}

pub(super) const SPAN_ARGS: &str = "from: createdAt, to: closedAt, unit: DAYS";

pub(super) fn explained(request: String, operations: Value) -> Request {
    query(
        &request,
        json!(m::all(json!([m::explain_pattern(
            json!({ "explain": { "operationNode": operations } })
        )]))),
    )
}

/// The plan of a request that calculates reads the dates through a node of its
/// own, and runs without error.
#[test]
#[mantra_macros::req_test("defra.query.date.explain")]
fn a_duration_is_explained() {
    let duration = json!({ "durationNode": { "selectNode": { "scanNode": {} } } });
    let top = || json!([{ "selectTopNode": duration.clone() }]);
    let item = format!("WorkItem {{ title d: DURATION({SPAN_ARGS}) }}");
    run(
        integration_test::scenario_id!(),
        vec![
            explained(format!("query @explain {{ {item} }}"), top()),
            explained(format!("query @explain(type: debug) {{ {item} }}"), top()),
            explained(format!("query @explain(type: execute) {{ {item} }}"), top()),
            explained(format!("query @explain(type: predict) {{ {item} }}"), top()),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.explain")]
fn an_aggregate_of_a_duration_is_explained() {
    let duration = json!({ "durationNode": { "selectNode": { "scanNode": {} } } });
    let top_level = json!([{ "topLevelNode": [
        { "selectTopNode": duration.clone() },
        { "sumNode": {} },
        { "countNode": {} },
        { "averageNode": {} },
    ] }]);
    let group = json!([{ "selectTopNode": { "averageNode": { "countNode": { "sumNode": {
        "groupNode": duration.clone(),
    } } } } }]);
    let aggregate = format!("AVG(WorkItem: {{duration: {{{SPAN_ARGS}}}}})");
    let grouped = format!(
        "WorkItem(groupBy: [kind]) {{ kind d: AVG(GROUP: {{duration: {{{SPAN_ARGS}}}}}) }}"
    );
    let related = format!("Project {{ name d: AVG(items: {{duration: {{{SPAN_ARGS}}}}}) }}");
    run(
        integration_test::scenario_id!(),
        vec![
            explained(
                format!("query @explain {{ {aggregate} }}"),
                top_level.clone(),
            ),
            explained(
                format!("query @explain(type: debug) {{ {aggregate} }}"),
                top_level.clone(),
            ),
            explained(
                format!("query @explain(type: execute) {{ {aggregate} }}"),
                top_level,
            ),
            explained(
                format!("query @explain(type: execute) {{ {grouped} }}"),
                group,
            ),
            explained(
                format!("query @explain {{ {related} }}"),
                json!([{ "selectTopNode": { "averageNode": { "countNode": { "sumNode": {
                    "selectNode": { "typeIndexJoin": {
                        "root": { "scanNode": {} },
                        "subType": { "selectTopNode": { "selectNode": { "durationNode": { "scanNode": {} } } } },
                    } },
                } } } } }]),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.explain")]
fn the_earliest_and_latest_are_explained() {
    let top_level = json!([{ "topLevelNode": [
        { "selectTopNode": { "selectNode": { "scanNode": {} } } },
        { "earliestNode": {} },
    ] }]);
    let latest = "Project { name l: LATEST(items: {field: closedAt}) }";
    run(
        integration_test::scenario_id!(),
        vec![
            explained(
                "query @explain { EARLIEST(WorkItem: {field: closedAt}) }".into(),
                top_level.clone(),
            ),
            explained(
                "query @explain(type: debug) { EARLIEST(WorkItem: {field: closedAt}) }".into(),
                top_level,
            ),
            query(
                &format!("query @explain(type: execute) {{ {latest} }}"),
                json!(m::all(json!([m::explain_target(
                    "latestNode",
                    false,
                    0,
                    json!({ "iterations": 3 })
                )]))),
            ),
            query(
                &format!("query @explain(type: predict) {{ {latest} }}"),
                json!(m::all(json!([m::explain_target(
                    "latestNode",
                    false,
                    0,
                    json!({ "sources": [{ "childFieldName": "closedAt", "fieldName": "items", "filter": null }] })
                )]))),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.invalid")]
fn a_duration_with_an_unknown_or_missing_argument_is_refused() {
    let required = |name: &str| {
        format!("Field \"DURATION\" argument \"{name}\" of type \"WorkItemDurationArg!\" is required but not provided.")
    };
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                &format!("query {{ WorkItem {{ d: DURATION({SPAN_ARGS}, since: createdAt) }} }}"),
                "Unknown argument \"since\" on field \"DURATION\" of type \"WorkItem\".",
            ),
            refused(
                "query { WorkItem { d: DURATION(to: closedAt, unit: DAYS) } }",
                &required("from"),
            ),
            refused(
                "query { WorkItem { d: DURATION(from: createdAt, unit: DAYS) } }",
                &required("to"),
            ),
            refused(
                "query { WorkItem { d: DURATION(from: createdAt, to: closedAt) } }",
                "Field \"DURATION\" argument \"unit\" of type \"DurationUnit!\" is required but not provided.",
            ),
            refused("query { WorkItem { DURATION } }", &required("from")),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.invalid")]
fn an_aggregate_duration_with_an_unknown_or_missing_part_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                &format!("query {{ AVG(WorkItem: {{duration: {{{SPAN_ARGS}, since: createdAt}}}}) }}"),
                "Argument \"WorkItem\" has invalid value {duration: {from: createdAt, since: createdAt, to: closedAt, unit: DAYS}}.\nIn field \"duration\": In field \"since\": Unknown field.",
            ),
            refused(
                "query { AVG(WorkItem: {duration: {from: createdAt, unit: DAYS}}) }",
                "Argument \"WorkItem\" has invalid value {duration: {from: createdAt, unit: DAYS}}.\nIn field \"duration\": In field \"to\": Expected \"WorkItemDurationArg!\", found null.",
            ),
        ],
    );
}
