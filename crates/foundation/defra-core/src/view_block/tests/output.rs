use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;
use serde_json::json;

use super::{cid, view_block_error};
use crate::view_block::{OutputDocument, ViewBlockError, MAX_OUTPUT_DEPTH};

#[test]
fn keeps_integers_and_floats_apart() {
    let output = OutputDocument::from_json(&json!({"i": 1, "f": 1.0, "n": -3})).expect("an object");
    assert_eq!(output.entries()["i"], Ipld::Integer(1));
    assert_eq!(output.entries()["f"], Ipld::Float(1.0));
    assert_eq!(output.entries()["n"], Ipld::Integer(-3));
    let back = output.to_json().expect("JSON");
    assert!(back["i"].is_u64());
    assert!(back["f"].is_f64());
    assert!(back["n"].is_i64());
}

#[test]
fn equal_documents_map_equally_whatever_their_key_order() {
    let one: serde_json::Value =
        serde_json::from_str(r#"{"b": 1, "a": {"y": 2, "x": 3}}"#).expect("JSON");
    let two: serde_json::Value =
        serde_json::from_str(r#"{"a": {"x": 3, "y": 2}, "b": 1}"#).expect("JSON");
    assert_eq!(
        OutputDocument::from_json(&one).expect("an object"),
        OutputDocument::from_json(&two).expect("an object")
    );
}

#[test]
fn refuses_anything_but_an_object() {
    for value in [json!([1]), json!(1), json!(null), json!("x")] {
        assert!(matches!(
            view_block_error(OutputDocument::from_json(&value).expect_err("refused")),
            ViewBlockError::OutputNotObject
        ));
    }
}

#[test]
fn refuses_what_json_cannot_carry() {
    for (value, what) in [
        (Ipld::Bytes(vec![1]), "a byte string"),
        (Ipld::Link(cid(1)), "a CID link"),
    ] {
        let nested = Ipld::List(vec![Ipld::Map(BTreeMap::from([(
            "y".to_owned(),
            value.clone(),
        )]))]);
        for value in [value, nested] {
            let refused = OutputDocument::from_entries(BTreeMap::from([("x".to_owned(), value)]));
            assert!(matches!(
                view_block_error(refused.expect_err("refused")),
                ViewBlockError::OutputNotJson(w) if w == what
            ));
        }
    }
}

/// An object holding arrays one inside the other, `depth` containers in all.
fn nested(depth: usize) -> serde_json::Value {
    let arrays = (1..depth).fold(json!(null), |inner, _| {
        serde_json::Value::Array(vec![inner])
    });
    json!({ "x": arrays })
}

#[test]
fn takes_an_output_at_the_depth_limit_and_none_deeper() {
    OutputDocument::from_json(&nested(MAX_OUTPUT_DEPTH)).expect("at the limit");
    for depth in [MAX_OUTPUT_DEPTH + 1, 1_000] {
        let error = view_block_error(
            OutputDocument::from_json(&nested(depth)).expect_err("past the limit"),
        );
        assert_eq!(
            error.to_string(),
            format!("view output nests {depth} levels; maximum is 126")
        );
    }
}
