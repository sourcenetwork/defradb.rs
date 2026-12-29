use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;
use serde_json::json;

use super::{cid, cid_v0, view_block_error};
use crate::block_encode::{Sink, NEGATIVE};
use crate::view_block::cbor;
use crate::view_block::{GroupHeader, OutputDocument, ViewBlockError, ViewItem, MAX_OUTPUT_DEPTH};

fn item(output: serde_json::Value) -> ViewItem {
    ViewItem {
        group: cid(2),
        index: 1,
        output: OutputDocument::from_json(&output).expect("an object"),
        view: cid(1),
    }
}

fn typed() -> serde_json::Value {
    json!({
        "name": "Ann",
        "age": 21,
        "score": 21.0,
        "zero": -0.0,
        "neg": i64::MIN,
        "big": u64::MAX,
        "tags": ["a", null, true, 1.5],
        "nested": {"bb": 1, "a": {"c": false}, "aa": null},
        "empty": {},
    })
}

fn refused(bytes: &[u8]) -> ViewBlockError {
    view_block_error(ViewItem::accept(bytes).expect_err("refused"))
}

/// Writes an item's output field into its encoding buffer.
trait WriteOutput: FnOnce(&mut Vec<u8>) {}

impl<F> WriteOutput for F where F: FnOnce(&mut Vec<u8>) {}

/// An item's bytes with the output written by `output`, every other field
/// as `item` writes it.
fn with_output<F>(output: F) -> Vec<u8>
where
    F: WriteOutput,
{
    let mut out = Vec::new();
    cbor::map_head(&mut out, 4);
    cbor::text(&mut out, "view");
    cbor::link(&mut out, &cid(1)).expect("a CIDv1");
    cbor::text(&mut out, "group");
    cbor::link(&mut out, &cid(2)).expect("a CIDv1");
    cbor::text(&mut out, "index");
    cbor::uint(&mut out, 1);
    cbor::text(&mut out, "output");
    output(&mut out);
    out
}

#[test]
fn round_trips_a_typed_output() {
    let written = item(typed());
    let bytes = written.encode().expect("encodes");
    let accepted = ViewItem::accept(&bytes).expect("accepted");
    assert_eq!(accepted, written);
    let json = accepted.output.to_json().expect("JSON");
    let mut expected = typed();
    expected["zero"] = json!(0.0);
    assert_eq!(json, expected);
    assert!(json["age"].is_u64());
    assert!(json["score"].is_f64());
    assert!(json["score"].is_f64());
}

#[test]
fn writes_negative_zero_as_zero() {
    let written = item(json!({"zero": -0.0}));
    let json = written.output.to_json().expect("JSON");
    assert!(json["zero"].as_f64().expect("a float").is_sign_positive());
    assert_eq!(
        written.encode().expect("encodes"),
        item(json!({"zero": 0.0})).encode().expect("encodes")
    );
    let negative = with_output(|out| {
        cbor::map_head(out, 1);
        cbor::text(out, "zero");
        out.put(&[0xfb]);
        out.put(&(-0.0f64).to_bits().to_be_bytes());
    });
    assert!(ViewItem::accept(&negative).is_err());
}

#[test]
fn writes_the_bytes_the_library_writes() {
    let written = item(typed());
    let map = BTreeMap::from([
        ("view".to_owned(), Ipld::Link(written.view)),
        ("group".to_owned(), Ipld::Link(written.group)),
        ("index".to_owned(), Ipld::Integer(1)),
        (
            "output".to_owned(),
            Ipld::Map(written.output.entries().clone()),
        ),
    ]);
    assert_eq!(
        written.encode().expect("encodes"),
        serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("the library encodes it")
    );
}

#[test]
fn round_trips_an_empty_output() {
    let written = item(json!({}));
    assert_eq!(
        ViewItem::accept(&written.encode().expect("encodes")).expect("accepted"),
        written
    );
}

#[test]
fn refuses_an_output_map_in_another_order() {
    let reordered = with_output(|out| {
        cbor::map_head(out, 2);
        cbor::text(out, "bb");
        cbor::uint(out, 1);
        cbor::text(out, "a");
        cbor::uint(out, 2);
    });
    assert!(ViewItem::accept(&reordered).is_err());
    let canonical = with_output(|out| {
        cbor::map_head(out, 2);
        cbor::text(out, "a");
        cbor::uint(out, 2);
        cbor::text(out, "bb");
        cbor::uint(out, 1);
    });
    assert!(ViewItem::accept(&canonical).is_ok());
}

#[test]
fn refuses_an_output_that_is_no_map() {
    let bytes = with_output(|out| cbor::uint(out, 5));
    assert!(matches!(
        refused(&bytes),
        ViewBlockError::Field {
            field: "output",
            ..
        }
    ));
}

#[test]
fn refuses_a_float_in_a_shorter_form() {
    let bytes = with_output(|out| {
        cbor::map_head(out, 1);
        cbor::text(out, "x");
        out.put(&[0xfa]);
        out.put(&1.5f32.to_bits().to_be_bytes());
    });
    assert!(ViewItem::accept(&bytes).is_err());
}

#[test]
fn refuses_an_integer_below_i64() {
    let bytes = with_output(|out| {
        cbor::map_head(out, 1);
        cbor::text(out, "x");
        crate::block_encode::head(out, NEGATIVE, u64::MAX);
    });
    assert!(matches!(
        refused(&bytes),
        ViewBlockError::IntegerOutOfRange(_)
    ));
}

#[test]
fn refuses_a_cidv0() {
    let mut written = item(json!({}));
    written.group = cid_v0(2);
    assert!(matches!(
        view_block_error(written.encode().expect_err("refused")),
        ViewBlockError::CidNotV1(_)
    ));
}

#[test]
fn belongs_only_to_its_own_version() {
    let header = GroupHeader {
        kind: 0,
        key: vec![1; 16],
        priority: 1,
        count: 2,
        parents: vec![],
        root: None,
        view: cid(1),
    };
    let header_cid = cid(2);
    let written = item(json!({"a": 1}));
    assert!(written.check_in_version(&header_cid, &header).is_ok());
    assert!(matches!(
        view_block_error(
            written
                .check_in_version(&cid(3), &header)
                .expect_err("refused")
        ),
        ViewBlockError::ItemGroupMismatch { .. }
    ));
    let other_view = GroupHeader {
        view: cid(8),
        ..header.clone()
    };
    assert!(matches!(
        view_block_error(
            written
                .check_in_version(&header_cid, &other_view)
                .expect_err("refused")
        ),
        ViewBlockError::ItemViewMismatch { .. }
    ));
    let one_item = GroupHeader { count: 1, ..header };
    assert!(matches!(
        view_block_error(
            written
                .check_in_version(&header_cid, &one_item)
                .expect_err("refused")
        ),
        ViewBlockError::ItemIndexOutOfRange { index: 1, count: 1 }
    ));
}

/// An item's bytes whose output is `depth` maps one inside the other, the
/// innermost holding a null, or nothing when `empty`.
fn nested_maps(depth: usize, empty: bool) -> Vec<u8> {
    with_output(|out| {
        for _ in 1..depth {
            cbor::map_head(out, 1);
            cbor::text(out, "x");
        }
        cbor::map_head(out, usize::from(!empty));
        if !empty {
            cbor::text(out, "x");
            out.put(&[0xf6]);
        }
    })
}

#[test]
fn reads_back_an_output_at_the_depth_limit() {
    for empty in [false, true] {
        let bytes = nested_maps(MAX_OUTPUT_DEPTH, empty);
        let item = ViewItem::accept(&bytes).expect("at the limit");
        assert_eq!(item.encode().expect("encodes"), bytes);
    }
}

/// One level past the limit the decoder's budget is spent, unless the
/// innermost map is empty; then the limit itself refuses the item.
#[test]
fn refuses_an_output_past_the_depth_limit() {
    let deeper = MAX_OUTPUT_DEPTH + 1;
    assert!(matches!(
        refused(&nested_maps(deeper, false)),
        ViewBlockError::Decode(serde_ipld_dagcbor::DecodeError::DepthOverflow { .. })
    ));
    assert!(matches!(
        refused(&nested_maps(deeper, true)),
        ViewBlockError::OutputTooDeep { depth, limit: MAX_OUTPUT_DEPTH } if depth == deeper
    ));
}
