use integration_test::actions::{AddCollection, GetCollections};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.collection_version.define.datetime_default")]
fn offset_defaults_preserve_the_instant() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Event {
                        east: DateTime @default(value: "2024-01-01T00:30:00+02:00")
                        west: DateTime @default(value: "2024-02-29T23:45:00.123400000-03:30")
                        zero: DateTime @default(value: "2024-01-01T00:30:00.000000001Z")
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Event",
                        "Fields": [
                            m::object(json!({"Name": "_docID"})),
                            m::object(json!({"Name": "east", "DefaultValue": "2023-12-31T22:30:00Z"})),
                            m::object(json!({"Name": "west", "DefaultValue": "2024-03-01T03:15:00.1234Z"})),
                            m::object(json!({"Name": "zero", "DefaultValue": "2024-01-01T00:30:00.000000001Z"})),
                        ],
                    }))],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
