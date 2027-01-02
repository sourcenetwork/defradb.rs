//! The aggregate is on the view, not in its stored query.
use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, RefreshViews, Request};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn ask(query: &str, expected: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

fn item(price: i64) -> Actions {
    AddDoc {
        collection: "Product".into(),
        doc_map: Some(json!({"price":price,"stock":price+1})),
        ..Default::default()
    }
    .into()
}

fn prices(cached: bool, values: &[i64]) -> Vec<Actions> {
    let mut actions = vec![AddCollection {
        sdl: "type Product { price: Int stock: Int }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend(values.iter().copied().map(item));
    actions.push(
        AddView {
            query: "Product { price stock }".into(),
            sdl: format!("type Prices @materialized(if: {cached}) {{ price: Int stock: Int }}")
                .into(),
            ..Default::default()
        }
        .into(),
    );
    if cached {
        actions.push(RefreshViews::default().into());
    }
    actions
}

const STATS: &str = "{
    n: COUNT(Prices: {})
    total: SUM(Prices: {field: price})
    low: MIN(Prices: {field: price})
    high: MAX(Prices: {field: price})
    mean: AVG(Prices: {field: price})
}";
const FILTERED: &str = "{
    n: COUNT(Prices: {filter: {price: {_gt: 3}}})
    total: SUM(Prices: {field: price, filter: {price: {_gt: 3}}})
}";

#[test]
#[mantra_macros::req_test("defra.view.root_aggregates")]
fn a_live_view_reduces_its_projected_rows() {
    let mut actions = prices(false, &[2, 5]);
    actions.push(ask(
        "{Prices(filter:{price:{_gt:3}}){price}}",
        json!({"Prices":[{"price":5}]}),
    ));
    actions.push(ask(
        STATS,
        json!({"n":2,"total":7,"low":2,"high":5,"mean":3.5}),
    ));
    actions.push(ask(FILTERED, json!({"n":1,"total":5})));
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.root_aggregates")]
fn a_cached_view_reduces_only_its_last_refresh() {
    let mut actions = prices(true, &[2, 5]);
    actions.push(item(8));
    actions.push(ask(
        "{Prices(filter:{price:{_gt:3}}){price}}",
        json!({"Prices":[{"price":5}]}),
    ));
    actions.push(ask(
        STATS,
        json!({"n":2,"total":7,"low":2,"high":5,"mean":3.5}),
    ));
    actions.push(ask(FILTERED, json!({"n":1,"total":5})));
    actions.push(RefreshViews::default().into());
    actions.push(ask(
        STATS,
        json!({"n":3,"total":15,"low":2,"high":8,"mean":5}),
    ));
    actions.push(ask(FILTERED, json!({"n":2,"total":13})));
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.root_aggregates")]
fn a_view_filter_can_read_a_field_outside_the_measure() {
    let mut actions = prices(false, &[2, 5]);
    actions.push(ask(
        "{
            n: COUNT(Prices: {filter: {stock: {_gt: 3}}})
            total: SUM(Prices: {field: price, filter: {stock: {_gt: 3}}})
        }",
        json!({"n": 1, "total": 5}),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.root_aggregates")]
fn an_empty_view_reduces_like_an_empty_collection() {
    let mut actions = prices(false, &[]);
    actions.push(ask(
        STATS,
        json!({"n":0,"total":0,"low":null,"high":null,"mean":0}),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.root_aggregates")]
fn three_view_rows_agree_with_the_source() {
    let mut actions = prices(false, &[1, 5, 3]);
    actions.push(ask(
        "{n:COUNT(Product:{}) total:SUM(Product:{field:price}) high:MAX(Product:{field:price})}",
        json!({"n":3,"total":9,"high":5}),
    ));
    actions.push(ask(
        "{n:COUNT(Prices:{}) total:SUM(Prices:{field:price}) high:MAX(Prices:{field:price})}",
        json!({"n":3,"total":9,"high":5}),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
