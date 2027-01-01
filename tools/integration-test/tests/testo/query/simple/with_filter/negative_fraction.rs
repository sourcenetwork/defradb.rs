//! The same quarter-unit fixture exercises a scan and an indexed range.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test(
    "go.query.simple.filter.range.lt",
    "go.query.simple.filter.range.leq",
    "go.query.simple.filter.range.gt",
    "go.query.simple.filter.range.geq"
)]
fn negative_fraction_ranges() {
    // The bound is -6 quarters. B and C both sit on it.
    let rows = [("D", -5), ("B", -6), ("A", -7), ("E", 0), ("C", -6)];
    let mut actions = vec![AddCollection {
        sdl: "type Plain { Name: String Score: Float }
              type Indexed { Name: String Score: Float @index }"
            .into(),
        ..Default::default()
    }
    .into()];

    for collection in ["Plain", "Indexed"] {
        for (name, quarters) in rows {
            actions.push(
                AddDoc {
                    collection: collection.into(),
                    doc_map: Some(json!({"Name": name, "Score": f64::from(quarters) / 4.0})),
                    ..Default::default()
                }
                .into(),
            );
        }
        for (predicate, names) in [
            ("_lt", &["A"][..]),
            ("_leq", &["A", "B", "C"]),
            ("_gt", &["D", "E"]),
            ("_geq", &["B", "C", "D", "E"]),
        ] {
            let expected: Vec<_> = names.iter().map(|name| json!({"Name": name})).collect();
            let filter = format!("{{Score: {{{predicate}: -1.5}}}}");
            let request = format!(
                "query {{ {collection}(filter: {filter}, order: {{Name: ASC}}) {{ Name }} }}"
            );
            actions.push(
                Request {
                    request: request.into(),
                    expected_data: json!({(collection): expected}),
                    common: Common {
                        compare: Some(true),
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .into(),
            );
            if collection == "Indexed" {
                actions.push(
                    Request {
                        request: format!(
                        "query @explain(type: execute) {{ Indexed(filter: {filter}) {{ Name }} }}"
                    )
                        .into(),
                        expected_data: m::explain_scan(json!({"indexFetches": m::at_least(1)})),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
