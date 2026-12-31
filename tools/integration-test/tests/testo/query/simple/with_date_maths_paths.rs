//! Every path a query can take gives a date calculation the right answer, or
//! refuses it (`defra.query.date`, #4892): a join, a view, a mutation's result,
//! a subscription, a version and a group never drop it.

use integration_test::actions::{
    Actions, AddCollection, AddView, RefreshViews, Request, SubscriptionRequest, TxnBegin,
    TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::with_date_maths::{
    as_reader, doc, query, refused, run, run_private, run_with_a_null_first, seeded, DAYS,
    DURATION, RUST_CLIENTS, SPAN,
};

pub(super) fn execute(id: &'static str, mut actions: Vec<Actions>, requests: Vec<Request>) {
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

pub(super) fn execute_streaming(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn with(mut request: Request, expected: Value) -> Request {
    request.expected_data = expected;
    request
}

pub(super) fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_field_named_duration_is_read_through_a_relation() {
    execute(
        integration_test::scenario_id!(),
        vec![
            collection(
                "type Project { name: String odds: [Odd] } type Odd { DURATION: Int at: DateTime project: Project }",
            ),
            doc("Project", json!({ "name": "p" }), "p").into(),
            doc(
                "Odd",
                json!({ "DURATION": 5, "at": "2026-11-01T00:00:00Z", "project": m::r("p") }),
                "o",
            )
            .into(),
        ],
        vec![
            query(
                "query { Project { name odds { DURATION } } }",
                json!({ "Project": [{ "name": "p", "odds": [{ "DURATION": 5 }] }] }),
            ),
            query(
                "query { Odd { DURATION project { name } } }",
                json!({ "Odd": [{ "DURATION": 5, "project": { "name": "p" } }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.top_level")]
fn a_variable_stands_for_the_duration_of_an_aggregate() {
    run(
        integration_test::scenario_id!(),
        vec![Request {
            variables: Some(
                json!({ "d": { "from": "createdAt", "to": "closedAt", "unit": "DAYS" } }),
            ),
            ..query(
                "query($d: WorkItem__DurationSelector) { AVG(WorkItem: {duration: $d}) }",
                json!({ "AVG": 1.75 }),
            )
        }],
    );
}

// Join reuse: an average of a duration leaves null durations out before its
// limit, which another aggregate of the relation must not share.

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.nulls")]
fn an_average_of_a_duration_does_not_lend_its_rows_to_another_aggregate() {
    let page = "order: {name: ASC}, limit: 1";
    run_with_a_null_first(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ Box {{ avg: AVG(things: {{{SPAN}}}) cnt: COUNT(things: {{}}) }} }}"),
                json!({ "Box": [{ "avg": 2, "cnt": 3 }] }),
            ),
            query(
                &format!("query {{ Box {{ cnt: COUNT(things: {{}}) avg: AVG(things: {{{SPAN}}}) }} }}"),
                json!({ "Box": [{ "avg": 2, "cnt": 3 }] }),
            ),
            query(
                &format!("query {{ Box {{ avg: AVG(things: {{{SPAN}}}) sum: SUM(things: {{{SPAN}}}) }} }}"),
                json!({ "Box": [{ "avg": 2, "sum": 4 }] }),
            ),
            query(
                &format!("query {{ Box {{ avg: AVG(things: {{{SPAN}, {page}}}) sum: SUM(things: {{{SPAN}, {page}}}) }} }}"),
                json!({ "Box": [{ "avg": 1, "sum": 0 }] }),
            ),
            query(
                &format!("query {{ Box {{ sum: SUM(things: {{{SPAN}, {page}}}) avg: AVG(things: {{{SPAN}, {page}}}) }} }}"),
                json!({ "Box": [{ "avg": 1, "sum": 0 }] }),
            ),
        ],
    );
}

// ACP: a duration inside a relation is measured only on rows the reader reads.

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.access")]
fn a_duration_of_a_relation_is_measured_only_on_the_documents_the_reader_may_read() {
    run_private(
        integration_test::scenario_id!(),
        vec![
            as_reader(query(
                "query { Project { name items { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
                json!({ "Project": [{ "name": "p1", "items": [{ "title": "b", "d": 1 }] }] }),
            )),
            as_reader(query(
                "query @explain(type: execute) { Project { name items { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
                json!(m::explain_target("durationNode", false, 0, json!({ "iterations": 2 }))),
            )),
        ],
    );
}

// Versions, subscriptions and the results of mutations.

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_duration_is_selected_with_the_versions_of_a_document() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                "query { WorkItem(filter: {title: {_eq: \"a\"}}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) _version { cid } } }",
                json!({ "WorkItem": [{ "title": "a", "d": 2.5, "_version": [{ "cid": m::cid() }] }] }),
            ),
            query(
                "query { Project(filter: {name: {_eq: \"p1\"}}) { name last: LATEST(items: {field: closedAt}) avg: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) _version { cid } } }",
                json!({ "Project": [{ "name": "p1", "last": "2026-11-03T12:00:00Z", "avg": 1.75, "_version": [{ "cid": m::cid() }] }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_duration_is_selected_at_a_version_of_a_document() {
    let mut first = query(
        "query { WorkItem(filter: {title: {_eq: \"a\"}}) { _version { cid } } }",
        Value::Null,
    );
    first.expected_data = json!({ "WorkItem": [{ "_version": [{ "cid": m::cid() }] }] });
    first.common.capture = captures([("cid", "/data/WorkItem/0/_version/0/cid")]);
    let at = Request {
        request: Text::concat([
            Text::from("query { WorkItem(cid: \""),
            Text::reference("cid"),
            Text::from("\") { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }"),
        ]),
        expected_data: json!({ "WorkItem": [{ "title": "a", "d": 2.5 }] }),
        ..Default::default()
    };
    let filtered = Request {
        request: Text::concat([
            Text::from("query { WorkItem(cid: \""),
            Text::reference("cid"),
            Text::from("\", filter: {_alias: {d: {_gt: 1}}}) { d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }"),
        ]),
        expected_error: Some("a filter on a duration is not available in a query at a commit".into()),
        ..Default::default()
    };
    run(integration_test::scenario_id!(), vec![first, at, filtered]);
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_duration_of_a_relation_is_refused_at_a_version() {
    let mut first = query(
        "query { Project(filter: {name: {_eq: \"p1\"}}) { _version { cid } } }",
        Value::Null,
    );
    first.expected_data = json!({ "Project": [{ "_version": [{ "cid": m::cid() }] }] });
    first.common.capture = captures([("cid", "/data/Project/0/_version/0/cid")]);
    let at = Request {
        request: Text::concat([
            Text::from("query { Project(cid: \""),
            Text::reference("cid"),
            Text::from("\") { name items { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }"),
        ]),
        expected_error: Some("a date calculation of a relation is not available in a query at a commit".into()),
        ..Default::default()
    };
    run(integration_test::scenario_id!(), vec![first, at]);
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_version_refuses_the_aggregates_of_dates() {
    let mut first = query(
        "query { Project(filter: {name: {_eq: \"p1\"}}) { _version { cid } } }",
        Value::Null,
    );
    first.expected_data = json!({ "Project": [{ "_version": [{ "cid": m::cid() }] }] });
    first.common.capture = captures([("cid", "/data/Project/0/_version/0/cid")]);
    let at = |selection: &str| {
        Request {
        request: Text::concat([
            Text::from("query { Project(cid: \""),
            Text::reference("cid"),
            Text::from(format!("\") {{ name {selection} }} }}")),
        ]),
        expected_error: Some(
            "the aggregates of a duration, EARLIEST and LATEST are not available in a query at a commit or in a subscription".into(),
        ),
        ..Default::default()
    }
    };
    run(
        integration_test::scenario_id!(),
        vec![
            first,
            at("last: LATEST(items: {field: closedAt})"),
            at("avg: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}})"),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_subscription_refuses_the_aggregates_of_dates() {
    let mut actions = seeded();
    actions.push(
        SubscriptionRequest {
            subscription: "sub0".into(),
            request: Some(
                "subscription { Project { name last: LATEST(items: {field: closedAt}) } }".into(),
            ),
            expected_error: Some(
                "the aggregates of a duration, EARLIEST and LATEST are not available in a query at a commit or in a subscription".into(),
            ),
            ..Default::default()
        }
        .into(),
    );
    execute_streaming(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn a_subscription_selects_a_duration() {
    let mut actions = seeded();
    actions.push(
        SubscriptionRequest {
            subscription: "sub0".into(),
            request: Some(
                "subscription { WorkItem { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }"
                    .into(),
            ),
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        doc(
            "WorkItem",
            json!({
                "title": "n", "createdAt": "2026-11-01T00:00:00Z", "closedAt": "2026-11-02T12:00:00Z",
            }),
            "n",
        )
        .into(),
    );
    actions.push(
        SubscriptionRequest {
            subscription: "sub0".into(),
            expected_data: json!({
                "events": [{ "data": { "WorkItem": [{ "title": "n", "d": 1.5 }] } }],
            }),
            ..Default::default()
        }
        .into(),
    );
    execute_streaming(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_mutation_has_the_duration_of_its_document() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                "mutation { update_WorkItem(filter: {title: {_eq: \"a\"}}, input: {points: 4}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }",
                json!({ "update_WorkItem": [{ "title": "a", "d": 2.5 }] }),
            ),
            query(
                "mutation { update_WorkItem(filter: {title: {_eq: \"b\"}}, input: {points: 6}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) _version { cid } } }",
                json!({ "update_WorkItem": [{ "title": "b", "d": 1, "_version": [{ "cid": m::cid() }, { "cid": m::cid() }] }] }),
            ),
            query(
                "mutation { create_WorkItem(input: {title: \"n\", createdAt: \"2026-11-01T00:00:00Z\", closedAt: \"2026-11-02T12:00:00Z\"}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }",
                json!({ "create_WorkItem": [{ "title": "n", "d": 1.5 }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_mutation_has_the_calculations_of_its_relations() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                "mutation { update_Project(filter: {name: {_eq: \"p1\"}}, input: {name: \"p1\"}) { name items(order: {title: ASC}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
                json!({ "update_Project": [{ "name": "p1", "items": [{ "title": "a", "d": 2.5 }, { "title": "b", "d": 1 }] }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_mutation_refuses_the_aggregates_of_dates() {
    let refusal = "the aggregates of a duration, EARLIEST and LATEST are not available in the result of a mutation";
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                "mutation { update_Project(filter: {name: {_eq: \"p1\"}}, input: {name: \"renamed\"}) { name avg: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) } }",
                refusal,
            ),
            refused(
                "mutation { update_Project(filter: {name: {_eq: \"p1\"}}, input: {name: \"renamed\"}) { name last: LATEST(items: {field: closedAt}) } }",
                refusal,
            ),
            query(
                "query { Project(order: {name: ASC}) { name } }",
                json!({ "Project": [{ "name": "p1" }, { "name": "p2" }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_mutation_refuses_the_aggregates_of_dates_in_its_relations() {
    let refusal = "the aggregates of a duration, EARLIEST and LATEST are not available in the result of a mutation";
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                "mutation { update_Project(filter: {name: {_eq: \"p1\"}}, input: {name: \"renamed\"}) { name items { title project { last: LATEST(items: {field: closedAt}) } } } }",
                refusal,
            ),
            refused(
                "mutation { update_Project(filter: {name: {_eq: \"p1\"}}, input: {name: \"renamed\"}) { name items { project { avg: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) } } } }",
                refusal,
            ),
            query(
                "query { Project(filter: {name: {_eq: \"p1\"}}) { name } }",
                json!({ "Project": [{ "name": "p1" }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.paths")]
fn the_result_of_a_delete_refuses_a_duration_before_it_deletes() {
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                "mutation { delete_WorkItem(filter: {title: {_eq: \"a\"}}) { _docID d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }",
                "a date calculation is not available in the result of a delete",
            ),
            query(
                "query { WorkItem(filter: {title: {_eq: \"a\"}}) { title } }",
                json!({ "WorkItem": [{ "title": "a" }] }),
            ),
        ],
    );
}

// Views: the calculations on the outer select of a query of a view.

fn run_open_items(id: &'static str, materialized: bool, requests: Vec<Request>) {
    let mut actions = vec![
        collection(
            "type Project { name: String items: [WorkItem] } type WorkItem { title: String kind: String createdAt: DateTime closedAt: DateTime project: Project }",
        ),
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
            json!({ "title": "c", "kind": "task", "project": m::r("p1"), "createdAt": "2026-11-05T00:00:00Z" }),
            "c",
        )
        .into(),
        AddView {
            query: "WorkItem { title kind createdAt closedAt }".into(),
            sdl: format!(
                "type OpenItems @materialized(if: {materialized}) {{ title: String kind: String createdAt: DateTime closedAt: DateTime }}"
            )
            .into(),
            ..Default::default()
        }
        .into(),
    ];
    if materialized {
        actions.push(
            RefreshViews {
                collection_name: Some("OpenItems".into()),
                ..Default::default()
            }
            .into(),
        );
    }
    execute(id, actions, requests);
}

const VIEW_REFUSAL: &str = "the aggregates of a duration, EARLIEST, LATEST and the DURATION of a relation are not available on a view";

fn open_items_requests() -> Vec<Request> {
    vec![
        query(
            &format!("query {{ OpenItems(order: {{title: ASC}}) {{ title {DAYS} }} }}"),
            json!({ "OpenItems": [{ "title": "a", "days": 2.5 }, { "title": "c", "days": Value::Null }] }),
        ),
        query(
            &format!("query {{ OpenItems(order: {{_alias: {{days: DESC}}}}, limit: 1) {{ title {DAYS} }} }}"),
            json!({ "OpenItems": [{ "title": "a", "days": 2.5 }] }),
        ),
        query(
            &format!("query {{ OpenItems(order: {{_alias: {{days: ASC}}}}, limit: 1) {{ title {DAYS} }} }}"),
            json!({ "OpenItems": [{ "title": "c", "days": Value::Null }] }),
        ),
        query(
            &format!("query {{ OpenItems(order: {{_alias: {{days: ASC}}}}, limit: 1, offset: 1) {{ title {DAYS} }} }}"),
            json!({ "OpenItems": [{ "title": "a", "days": 2.5 }] }),
        ),
        query(
            &format!("query {{ avg: AVG(OpenItems: {{{DURATION}}}) first: EARLIEST(OpenItems: {{field: closedAt}}) last: LATEST(OpenItems: {{field: createdAt}}) }}"),
            json!({ "avg": 2.5, "first": "2026-11-03T12:00:00Z", "last": "2026-11-05T00:00:00Z" }),
        ),
        refused(
            &format!("query {{ OpenItems(groupBy: [kind]) {{ kind avg: AVG(GROUP: {{{DURATION}}}) }} }}"),
            VIEW_REFUSAL,
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.query.date.view")]
fn a_live_view_is_queried_with_the_date_calculations() {
    run_open_items(
        integration_test::scenario_id!(),
        false,
        open_items_requests(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.view")]
fn a_materialized_view_is_queried_with_the_date_calculations() {
    run_open_items(
        integration_test::scenario_id!(),
        true,
        open_items_requests(),
    );
}

// GROUP.

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_group_aggregate_filters_by_a_field_it_does_not_select() {
    run(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ WorkItem(groupBy: [kind], filter: {{kind: {{_eq: \"bug\"}}}}) {{ kind d: AVG(GROUP: {{{DURATION}, filter: {{title: {{_eq: \"a\"}}}}}}) e: EARLIEST(GROUP: {{field: closedAt, filter: {{title: {{_eq: \"a\"}}}}}}) }} }}"),
                json!({ "WorkItem": [{ "kind": "bug", "d": 2.5, "e": "2026-11-03T12:00:00Z" }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_group_aggregate_orders_before_its_limit() {
    let page = "order: {name: DESC}, limit: 1";
    run_with_a_null_first(
        integration_test::scenario_id!(),
        vec![
            query(
                &format!("query {{ Thing(groupBy: [grp]) {{ grp d: AVG(GROUP: {{{SPAN}, {page}}}) e: EARLIEST(GROUP: {{field: end, {page}}}) }} }}"),
                json!({ "Thing": [{ "grp": "g", "d": 3, "e": "2026-11-04T00:00:00Z" }] }),
            ),
            query(
                &format!("query {{ Thing(groupBy: [grp]) {{ grp d: SUM(GROUP: {{{SPAN}, order: {{name: DESC}}, limit: 1, offset: 1}}) }} }}"),
                json!({ "Thing": [{ "grp": "g", "d": 1 }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_duration_is_aggregated_over_the_groups_of_a_group() {
    run(
        integration_test::scenario_id!(),
        vec![query(
            &format!("query {{ WorkItem(groupBy: [kind], filter: {{kind: {{_eq: \"bug\"}}}}) {{ kind GROUP(groupBy: [title], order: {{title: ASC}}) {{ title d: AVG(GROUP: {{{DURATION}}}) e: EARLIEST(GROUP: {{field: closedAt}}) }} }} }}"),
            json!({ "WorkItem": [{ "kind": "bug", "GROUP": [
                { "title": "a", "d": 2.5, "e": "2026-11-03T12:00:00Z" },
                { "title": "b", "d": 1, "e": "2026-11-02T00:00:00Z" },
            ] }] }),
        )],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.aggregate.group")]
fn a_date_calculation_in_the_groups_of_a_relation_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![refused(
            &format!("query {{ Project(filter: {{name: {{_eq: \"p1\"}}}}) {{ name items(groupBy: [kind]) {{ kind d: AVG(GROUP: {{{DURATION}}}) }} }} }}"),
            "a date calculation is not available in the groups of a relation's selection",
        )],
    );
}

// Validation: a collection without a date has no calculation.

const PLAIN: &str = "type Plain { name: String score: Int }";

#[test]
#[mantra_macros::req_test("defra.query.date.introspection")]
fn a_collection_without_a_date_refuses_the_calculations() {
    execute(
        integration_test::scenario_id!(),
        vec![collection(PLAIN)],
        vec![
            refused(
                "query { Plain { d: DURATION(from: UTC_NOW, to: UTC_NOW, unit: SECONDS) } }",
                "Cannot query field \"DURATION\" on type \"Plain\".",
            ),
            refused(
                "query { AVG(Plain: {duration: {from: UTC_NOW, to: UTC_NOW, unit: SECONDS}}) }",
                "In field \"duration\": Unknown field.",
            ),
            refused(
                "query { EARLIEST(Plain: {field: name}) }",
                "Unknown argument \"Plain\" on field \"EARLIEST\"",
            ),
            refused(
                "query { Plain(groupBy: [name]) { name e: EARLIEST(field: name) } }",
                "Unknown argument \"field\" on field \"EARLIEST\" of type \"Plain\".",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.existing_names")]
fn a_collection_with_a_field_named_like_a_calculation_refuses_the_calculation() {
    execute(
        integration_test::scenario_id!(),
        vec![collection(
            "type Odd { DURATION: Int EARLIEST: String at: DateTime }",
        )],
        vec![
            refused(
                "query { Odd { d: DURATION(from: at, to: UTC_NOW, unit: SECONDS) } }",
                "Unknown argument \"from\" on field \"DURATION\" of type \"Odd\".",
            ),
            refused(
                "query { Odd(groupBy: [at]) { at e: EARLIEST(GROUP: {field: at}) } }",
                "Unknown argument \"GROUP\" on field \"EARLIEST\" of type \"Odd\".",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.earliest_latest")]
fn the_bare_earliest_and_latest_of_a_group_take_a_date_field() {
    run(
        integration_test::scenario_id!(),
        vec![
            with(
                query(
                    "query { WorkItem(groupBy: [kind], filter: {kind: {_eq: \"bug\"}}) { kind e: EARLIEST(field: closedAt) } }",
                    Value::Null,
                ),
                json!({ "WorkItem": [{ "kind": "bug", "e": "2026-11-02T00:00:00Z" }] }),
            ),
            refused(
                "query { WorkItem(groupBy: [kind]) { kind e: EARLIEST(field: points) } }",
                "Expected type \"WorkItemDateFieldsArg\", found points.",
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.invalid")]
fn a_bare_duration_is_refused_alike_in_a_relation_and_at_the_top() {
    let error = "Field \"DURATION\" argument \"from\" of type \"WorkItemDurationArg!\" is required but not provided.";
    run(
        integration_test::scenario_id!(),
        vec![
            refused("query { WorkItem { DURATION } }", error),
            refused("query { Project { items { DURATION } } }", error),
        ],
    );
}

// Introspection.

#[test]
#[mantra_macros::req_test("defra.query.date.introspection")]
fn a_collection_whose_dates_are_in_a_relation_has_the_extremes_of_that_relation() {
    execute(
        integration_test::scenario_id!(),
        vec![collection(
            "type Project { name: String items: [WorkItem] } type WorkItem { title: String closedAt: DateTime project: Project }",
        )],
        vec![query(
            r#"query { project: __type(name: "Project") { fields { name args { name type { name } } } } }"#,
            json!({ "project": { "fields": m::all(json!([
                m::first_where("name", "EARLIEST", json!({ "name": "EARLIEST", "args": m::unordered(json!([
                    { "name": "items", "type": { "name": "WorkItem__DateSelector" } },
                ])) })),
                m::first_where("name", "LATEST", json!({ "name": "LATEST", "args": m::unordered(json!([
                    { "name": "items", "type": { "name": "WorkItem__DateSelector" } },
                ])) })),
            ])) } }),
        )],
    );
}

// UTC_NOW is one moment for the whole request.

#[test]
#[mantra_macros::req_test("defra.query.date.duration.now")]
fn every_utc_now_of_a_request_in_a_transaction_is_the_same_moment() {
    // The filter leaves out a null age, which would be equal to another null.
    let age = "DURATION(from: createdAt, to: UTC_NOW, unit: SECONDS)";
    let mut request = query(
        &format!("query {{ a: WorkItem(filter: {{title: {{_eq: \"a\"}}, _alias: {{x: {{_gt: 0}}}}}}) {{ x: {age} }} b: WorkItem(filter: {{title: {{_eq: \"b\"}}, _alias: {{x: {{_gt: 0}}}}}}) {{ x: {age} }} }}"),
        json!({ "a": [{ "x": m::same("age") }], "b": [{ "x": m::same("age") }] }),
    );
    request.txn = Some(0);
    let mut actions = seeded();
    actions.push(TxnBegin::default().into());
    actions.push(request.into());
    actions.push(TxnCommit::default().into());
    execute(integration_test::scenario_id!(), actions, vec![]);
}

// A relation's own `_alias` filter and order, with a limit.

fn alias_requests() -> Vec<Request> {
    vec![
        query(
            "query { Project(filter: {name: {_eq: \"p1\"}}) { name items(filter: {_alias: {d: {_gt: 1}}}, order: {_alias: {d: DESC}}, limit: 1) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
            json!({ "Project": [{ "name": "p1", "items": [{ "title": "a", "d": 2.5 }] }] }),
        ),
        query(
            "query { Project(filter: {name: {_eq: \"p1\"}}) { name items(order: {_alias: {d: ASC}}, limit: 1) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } } }",
            json!({ "Project": [{ "name": "p1", "items": [{ "title": "b", "d": 1 }] }] }),
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.filter_order")]
fn a_duration_of_a_relation_is_filtered_and_ordered_through_its_alias() {
    run(integration_test::scenario_id!(), alias_requests());
}

#[test]
#[mantra_macros::req_test("defra.query.date.duration.filter_order")]
fn a_duration_of_a_relation_is_filtered_and_ordered_through_its_alias_in_a_transaction() {
    let mut actions = seeded();
    actions.push(TxnBegin::default().into());
    for mut request in alias_requests() {
        request.txn = Some(0);
        actions.push(request.into());
    }
    actions.push(TxnCommit::default().into());
    execute(integration_test::scenario_id!(), actions, vec![]);
}
