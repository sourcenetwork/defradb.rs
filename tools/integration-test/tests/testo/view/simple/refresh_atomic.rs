use integration_test::actions::{
    AddCollection, AddDoc, AddView, DeleteCollection, RefreshViews, Request, Truncate, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

#[test]
#[mantra_macros::req_test("defra.view.refresh.atomic_cache")]
fn failed_refresh_preserves_previous_rows() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type ReceiptSource { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 7})),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "ReceiptSource { value }".into(),
                sdl: "type ReceiptView @storage(mode: Materialized) { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            DeleteCollection {
                names: vec!["ReceiptSource".into()],
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                expected_error: Some(
                    "failed to execute view query: collection not found: ReceiptSource".into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh.atomic_cache")]
fn refresh_replaces_previous_rows() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type ReceiptSource { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 7})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 9})),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "ReceiptSource { value }".into(),
                sdl: "type ReceiptView @storage(mode: Materialized) { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 11})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView(order: {value: ASC}) { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 7}, {"value": 9}]}),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 11}]}),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.view.constraints")]
#[mantra_macros::req_test("go.view.materialized")]
fn named_refresh_preserves_arrays_larger_than_the_view_size_constraint() {
    let original = json!({
        "name": "Alice",
        "pointsListInt": [1, 2, 3],
        "pointsListFloat32": [1.0, 2.0, 3.0],
        "pointsListFloat64": [1.0, 2.0, 3.0],
    });
    let updated = json!({
        "name": "Alice",
        "pointsListInt": [6, 4, 5],
        "pointsListFloat32": [3.25, 1.5, 2.75],
        "pointsListFloat64": [8.125, 9.625, 7.875],
    });
    let refresh = || RefreshViews {
        collection_name: Some("UserView".into()),
        ..Default::default()
    };
    let read = |source: &Value, cached: Option<&Value>| Request {
        request: r#"query {
            User { name pointsListInt pointsListFloat32 pointsListFloat64 }
            UserView { name pointsListInt pointsListFloat32 pointsListFloat64 }
            UserNames { name }
        }"#
        .into(),
        expected_data: json!({
            "User": [source],
            "UserView": cached.as_slice(),
            "UserNames": [],
        }),
        ..Default::default()
    };

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"type User {
                    name: String
                    pointsListInt: [Int!]
                    pointsListFloat32: [Float32!]
                    pointsListFloat64: [Float64!]
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name pointsListInt pointsListFloat32 pointsListFloat64 }".into(),
                sdl: r#"type UserView @materialized(if: true) {
                    name: String
                    pointsListInt: [Int!] @constraints(size: 2)
                    pointsListFloat32: [Float32!] @constraints(size: 2)
                    pointsListFloat64: [Float64!] @constraints(size: 2)
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            // A refresh that ignores the selector would also populate this cache.
            AddView {
                query: "User { name }".into(),
                sdl: "type UserNames @materialized(if: true) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(original.clone()),
                common: Common {
                    capture: captures([("alice", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read(&original, None).into(),
            refresh().into(),
            read(&original, Some(&original)).into(),
            UpdateDoc {
                collection: "User".into(),
                doc_id: Text::reference("alice"),
                doc_map: updated.clone(),
                ..Default::default()
            }
            .into(),
            read(&updated, Some(&original)).into(),
            refresh().into(),
            read(&updated, Some(&updated)).into(),
        ],
        ..Default::default()
    }
    .execute();
}
