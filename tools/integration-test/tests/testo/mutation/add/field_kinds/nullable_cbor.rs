use ciborium::Value;
use document::encoding::{cbor_to_normal_value, normal_value_to_cbor};
use document::NormalValue;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.document.nullable_cbor")]
fn nullable_integers_keep_their_wire_values() {
    for n in [
        i64::MIN,
        -(1_i64 << 53) - 1,
        (1_i64 << 53) - 1,
        (1_i64 << 53) + 1,
        i64::MAX,
    ] {
        for items in [
            vec![None, Some(n)],
            vec![Some(n), None],
            vec![None, None, Some(n), None, Some(0)],
        ] {
            let expected = Value::Array(
                items
                    .iter()
                    .map(|item| match item {
                        Some(value) => Value::Integer((*value).into()),
                        None => Value::Null,
                    })
                    .collect(),
            );
            let encoded =
                normal_value_to_cbor(&NormalValue::NillableIntElementArray(items)).unwrap();
            assert_eq!(encoded, expected);
            let decoded = cbor_to_normal_value(encoded).unwrap();
            assert_eq!(normal_value_to_cbor(&decoded).unwrap(), expected);
        }
    }

    // With no integers there is no evidence for an integer element type.
    for items in [vec![], vec![Value::Null, Value::Null]] {
        let decoded = cbor_to_normal_value(Value::Array(items.clone())).unwrap();
        assert_eq!(normal_value_to_cbor(&decoded).unwrap(), Value::Array(items));
    }
    for (last, expected) in [
        (Value::Text("x".into()), json!("x")),
        (Value::Integer(u64::MAX.into()), json!(u64::MAX)),
        (Value::Float(0.5), json!(0.5)),
    ] {
        let mixed = Value::Array(vec![Value::Null, Value::Integer(3.into()), last]);
        assert_eq!(
            cbor_to_normal_value(mixed).unwrap(),
            NormalValue::JsonArray(vec![json!(null), json!(3), expected])
        );
    }
    let json = NormalValue::JsonArray(vec![json!(null), json!(3)]);
    assert_eq!(
        normal_value_to_cbor(&json).unwrap(),
        Value::Array(vec![Value::Null, Value::Float(3.0)])
    );
}
