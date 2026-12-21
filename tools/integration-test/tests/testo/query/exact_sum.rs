use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.sum.exact_integer")]
fn nested_integer_sums_preserve_exact_totals() {
    const TWO_POW_53: i64 = 1 << 53;
    const ODD_TOTAL: i64 = TWO_POW_53 + 1;

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Scores {
                        Name: String
                        Verified: Boolean
                        Points: Int
                        Weight: Float64
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Scores".into(),
                docs: Some(vec![
                    json!({ "Name": "Odd", "Verified": true, "Points": TWO_POW_53, "Weight": TWO_POW_53 }),
                    json!({ "Name": "Odd", "Verified": true, "Points": 0, "Weight": 1 }),
                    json!({ "Name": "Odd", "Verified": false, "Points": 1, "Weight": 1 }),
                    json!({ "Name": "Cancel", "Verified": true, "Points": TWO_POW_53 }),
                    json!({ "Name": "Cancel", "Verified": true, "Points": 1 }),
                    json!({ "Name": "Cancel", "Verified": false, "Points": -TWO_POW_53 }),
                ]),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        SUM(Scores: {field: Points, filter: {Name: {_eq: "Odd"}}})
                    }
                "#
                .into(),
                expected_data: json!({ "SUM": ODD_TOTAL }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Scores(groupBy: [Name]) {
                            Name
                            SUM(GROUP: {field: SUM})
                            GROUP(groupBy: [Verified]) {
                                Verified
                                SUM(GROUP: {field: Points})
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Scores": [
                        {
                            "Name": "Odd",
                            "SUM": ODD_TOTAL,
                            "GROUP": [
                                { "Verified": true, "SUM": TWO_POW_53 },
                                { "Verified": false, "SUM": 1 },
                            ],
                        },
                        {
                            "Name": "Cancel",
                            "SUM": 1,
                            "GROUP": [
                                { "Verified": true, "SUM": ODD_TOTAL },
                                { "Verified": false, "SUM": -TWO_POW_53 },
                            ],
                        },
                    ],
                }),
                common: Common {
                    unordered_documents: vec!["/data/Scores".into()],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Scores(groupBy: [Name], filter: {Name: {_eq: "Odd"}}) {
                            Name
                            SUM(GROUP: {field: Subtotal})
                            GROUP(groupBy: [Verified]) {
                                Verified
                                Subtotal: SUM(GROUP: {field: Weight})
                            }
                        }
                    }
                "#
                .into(),
                // Both additions of 1 round away in Float64, even though the
                // inner totals are whole JSON numbers read under an alias.
                expected_data: json!({
                    "Scores": [{
                        "Name": "Odd",
                        "SUM": TWO_POW_53,
                        "GROUP": [
                            { "Verified": true, "Subtotal": TWO_POW_53 },
                            { "Verified": false, "Subtotal": 1 },
                        ],
                    }],
                }),
                common: Common {
                    unordered_documents: vec!["/data/Scores".into()],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.sum.exact_integer")]
fn mixed_sources_sum_in_floating_point_from_the_first_value() {
    const TWO_POW_53: i64 = 1 << 53;

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { testScores: [Int] pageRatings: [Float] }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({
                    "testScores": [TWO_POW_53, 1, 1],
                    "pageRatings": [0.5],
                })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            intsFirst: SUM(testScores: {}, pageRatings: {})
                            floatsFirst: SUM(pageRatings: {}, testScores: {})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Users": [{ "intsFirst": TWO_POW_53, "floatsFirst": TWO_POW_53 }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
