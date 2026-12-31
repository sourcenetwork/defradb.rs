use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

const DOCS: i64 = 8_000;
/// Go's server takes over 30 seconds, its client's timeout, to save 1,000 documents in one request.
const BATCH: i64 = 100;

/// Three documents in twenty match, and nothing indexes the filtered field. The engine gathers
/// matches 1,024 at a time; at this share they never add up to exactly that many at the end of a
/// page, which is the case that has to work. One in five would, and would prove nothing.
#[test]
#[mantra_macros::req_test("defra.query.aggregate.filtered-any-size")]
fn filtered_totals_cover_every_match_of_a_large_collection() {
    let mut actions = vec![AddCollection {
        sdl: "type Order { tier: Int  amount: Int }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend((0..DOCS / BATCH).map(|batch| {
        let docs = (batch * BATCH..(batch + 1) * BATCH)
            .map(|n| json!({ "tier": i64::from(n % 20 < 3), "amount": n }))
            .collect();
        AddDoc {
            collection: "Order".into(),
            docs: Some(docs),
            ..Default::default()
        }
        .into()
    }));
    // The matches are 0, 1, 2, 20, 21, 22, … 7982: 1,200 of them, 3,991 on average.
    for (request, expected_data) in [
        (
            "query { COUNT(Order: {filter: {tier: {_eq: 1}}}) }",
            json!({ "COUNT": 1_200 }),
        ),
        (
            "query { SUM(Order: {field: amount, filter: {tier: {_eq: 1}}}) }",
            json!({ "SUM": 4_789_200 }),
        ),
        (
            "query { AVG(Order: {field: amount, filter: {tier: {_eq: 1}}}) }",
            json!({ "AVG": 3_991.0 }),
        ),
        (
            "query { Order(filter: {tier: {_eq: 1}}, groupBy: [tier]) { tier COUNT(GROUP: {}) } }",
            json!({ "Order": [{ "tier": 1, "COUNT": 1_200 }] }),
        ),
    ] {
        actions.push(
            Request {
                request: request.into(),
                expected_data,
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
