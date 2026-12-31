use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn check_ranges(sdl: &str) {
    let mut actions = vec![AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()];
    for (label, score) in [("a", 0.1), ("b", 1.0), ("c", 1.0), ("d", 16777216.0)] {
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({ "label": label, "batch": 3, "score": score })),
                common: Common {
                    capture: captures([(label, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for (comparison, ids) in [
        ("_gt: 0.99999999", &["b", "c", "d"][..]),
        ("_lt: 1.00000001", &["a", "b", "c"]),
        ("_gt: 1.0", &["d"]),
        ("_lt: 1.0", &["a"]),
        ("_geq: 1.00000001", &["d"]),
        ("_leq: 0.99999999", &["a"]),
        // The stored 0.1f32 lies above 0.1 even though both print as 0.1.
        ("_gt: 0.1", &["a", "b", "c", "d"]),
        ("_gt: 0.10000000001", &["a", "b", "c", "d"]),
        ("_gt: 0.10000000149011612", &["b", "c", "d"]),
        ("_leq: 0.1", &[]),
        ("_lt: 16777217", &["a", "b", "c", "d"]),
    ] {
        let rows: Vec<Value> = ids.iter().map(|id| json!({"_docID": m::r(id)})).collect();
        actions.push(
            Request {
                request: format!("query {{ Item(filter: {{batch: {{_eq: 3}}, score: {{{comparison}}}}}, order: {{label: ASC}}) {{ _docID }} }}").into(),
                expected_data: json!({ "Item": rows }),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.range_filter.float32")]
fn rounded_endpoints_match_the_unindexed_filter() {
    check_ranges("type Item { label: String batch: Int score: Float32 }");
    check_ranges("type Item { label: String batch: Int score: Float32 @index }");
    check_ranges(
        r#"type Item @index(includes: [{field: "batch"}, {field: "score", direction: DESC}]) { label: String batch: Int score: Float32 }"#,
    );
}
