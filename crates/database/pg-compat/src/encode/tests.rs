use bytes::Buf;
use futures::{FutureExt, StreamExt};
use schema::{CType, FieldDescription, ScalarKind};
use serde_json::json;

use super::*;

#[test]
#[mantra_macros::req_test("defra.pg_compat.jsonb_results")]
fn jsonb_cells_round_trip() {
    let collection = CollectionVersion::new(
        "Items",
        "version",
        "Items",
        vec![FieldDescription::new(
            "payload",
            "payload",
            FieldKind::Scalar(ScalarKind::NillableJson),
            CType::LwwRegister,
        )],
    );
    let docs = [
        json!({"payload": "123"}),
        json!({"payload": "hello"}),
        json!({"payload": true}),
        json!({"payload": false}),
        json!({"payload": "\"quoted\"\\line\n\t雪"}),
        json!({"payload": ""}),
        json!({"payload": "null"}),
        json!({"payload": 123}),
        json!({"payload": u64::MAX}),
        json!({"payload": -1.25}),
        json!({"payload": {"nested": [true, null]}}),
        json!({"payload": ["123", 123, null]}),
        json!({"payload": null}),
        json!({}),
    ];
    let Response::Query(mut query) =
        encode_response(&docs, &collection, &["payload".into()]).unwrap()
    else {
        panic!("expected query rows");
    };
    let schema = query.row_schema();
    assert_eq!(schema.len(), 1);
    assert_eq!(schema[0].name(), "payload");
    assert_eq!(schema[0].datatype(), &Type::JSONB);
    assert_eq!(schema[0].format(), FieldFormat::Text);
    let rows = query.data_rows();
    for doc in docs {
        let next = rows.next().now_or_never().unwrap();
        let mut row = next.unwrap().unwrap();
        assert_eq!(row.field_count, 1);
        let length = row.data.get_i32();
        if doc["payload"].is_null() {
            assert_eq!(length, -1);
            assert!(row.data.is_empty());
        } else {
            assert_eq!(usize::try_from(length).unwrap(), row.data.len());
            let decoded: JsonValue = serde_json::from_slice(&row.data).unwrap();
            assert_eq!(decoded, doc["payload"]);
        }
    }
    assert!(rows.next().now_or_never().unwrap().is_none());
}
