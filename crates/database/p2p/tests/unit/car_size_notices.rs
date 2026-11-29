use super::*;
use ciborium::Value;
use multihash_codetable::{Code, MultihashDigest};

fn cid(data: &[u8]) -> Cid {
    Cid::new_v1(0x71, Code::Sha2_256.digest(data))
}

#[test]
fn legacy_decoder_keeps_useful_blocks_and_ignores_size_notices() {
    let root = cid(b"oversized");
    let small = cid(b"small");
    let notices = [(root, CAR_MAX_REPLY_BYTES + 1)];
    let car = encode_car_response(&[root], &[(&small, b"small")], &notices).unwrap();
    assert_eq!(decode_car_oversized(&car).unwrap(), notices);
    assert_eq!(
        decode_car(&car).unwrap(),
        (vec![root], vec![(small, b"small".to_vec())])
    );

    let empty = encode_car_response(&[root], &[], &notices).unwrap();
    assert!(!car_has_any_block(&empty));
    assert_eq!(decode_car_oversized(&empty).unwrap(), notices);
    assert!(decode_car_oversized(&encode_car(&[root], &[]).unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn malformed_size_notices_are_rejected() {
    let root = cid(b"root");
    let notice = |size: i64| {
        Value::Array(vec![
            Value::Bytes(root.to_bytes()),
            Value::Integer(size.into()),
        ])
    };
    for value in [
        Value::Bool(true),
        Value::Array(vec![Value::Bool(true)]),
        Value::Array(vec![notice(-1)]),
        Value::Array(vec![notice(CAR_MAX_REPLY_BYTES as i64)]),
        Value::Array(vec![Value::Array(vec![
            Value::Bytes(vec![0]),
            Value::Integer((CAR_MAX_REPLY_BYTES as u64 + 1).into()),
        ])]),
        Value::Array(vec![
            notice(CAR_MAX_REPLY_BYTES as i64 + 1);
            CAR_MAX_BLOCKS + 1
        ]),
    ] {
        let mut header = Vec::new();
        ciborium::into_writer(
            &Value::Map(vec![(Value::Text("oversized".into()), value)]),
            &mut header,
        )
        .unwrap();
        let mut car = Vec::new();
        write_varint_prefixed(&mut car, &header);
        assert!(decode_car_oversized(&car).is_err());
    }
    assert!(decode_car_oversized(&[]).is_err());
    assert!(decode_car_oversized(&[127, 0]).is_err());
}

#[test]
fn continuation_round_trips_and_leaves_ordinary_headers_unchanged() {
    let root = cid(b"root");
    let next = cid(b"next");
    let ordinary = encode_car(&[root], &[(&root, b"root")]).unwrap();
    assert!(decode_car_continuation(&ordinary).unwrap().is_empty());

    let paged = encode_car_response_with_continuation(
        &[root],
        &[(&root, b"root")],
        &[],
        &[next],
        Some(&root),
    )
    .unwrap();
    assert_eq!(decode_car_continuation(&paged).unwrap(), vec![next]);
    assert_eq!(decode_car(&paged).unwrap().0, vec![root]);
}

#[test]
fn continuation_response_keeps_the_original_request_root() {
    let root = cid(b"root");
    let frontier = cid(b"frontier");
    let ordinary = encode_car(&[root], &[]).unwrap();
    assert_eq!(decode_car_response_root(&ordinary).unwrap(), None);
    let response = encode_car_response_with_continuation(
        &[frontier],
        &[(&frontier, b"frontier")],
        &[],
        &[],
        Some(&root),
    )
    .unwrap();
    assert_eq!(decode_car_response_root(&response).unwrap(), Some(root));
    assert_eq!(decode_car(&response).unwrap().0, vec![frontier]);
}

#[test]
fn malformed_continuations_are_rejected() {
    let root = cid(b"root");
    for value in [
        Value::Bool(true),
        Value::Array(vec![Value::Bool(true)]),
        Value::Array(vec![Value::Bytes(vec![0])]),
        Value::Array(vec![Value::Bytes(root.to_bytes()); CAR_MAX_BLOCKS + 1]),
    ] {
        let mut header = Vec::new();
        ciborium::into_writer(
            &Value::Map(vec![(Value::Text("continuation".into()), value)]),
            &mut header,
        )
        .unwrap();
        let mut car = Vec::new();
        write_varint_prefixed(&mut car, &header);
        assert!(decode_car_continuation(&car).is_err());
    }
}

#[test]
fn a_busy_reply_is_a_header_only_car_older_peers_can_decode() {
    let root = cid(b"root");
    let busy = encode_car_busy(&root).unwrap();
    assert!(is_car_busy(&busy));
    assert!(!car_has_any_block(&busy));
    let (roots, blocks) = decode_car(&busy).unwrap();
    assert_eq!(roots, vec![root]);
    assert!(blocks.is_empty());
}

#[test]
fn only_the_busy_header_reads_as_busy() {
    let root = cid(b"root");
    assert!(!is_car_busy(&[]));
    assert!(!is_car_busy(&encode_car(&[root], &[]).unwrap()));
    assert!(!is_car_busy(
        &encode_car(&[root], &[(&root, b"block".as_slice())]).unwrap()
    ));
    let mut busy_with_block = encode_car_busy(&root).unwrap();
    busy_with_block.extend_from_slice(&[3, 1, 2, 3]);
    assert!(!is_car_busy(&busy_with_block));
    assert!(!is_car_busy(&[0x7f, 0xaa]));
}
