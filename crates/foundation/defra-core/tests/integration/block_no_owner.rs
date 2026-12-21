//! The `noOwner` statement of a block: written only when made, one encoding,
//! and part of the bytes the block's CID and signature cover.

use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta, LwwDeltaPayload};

fn genesis() -> Block {
    Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "bafyversion".to_owned(),
            priority: 1,
            status: 1,
        }),
        Vec::new(),
        Vec::new(),
    )
}

fn stated() -> Block {
    let mut block = genesis();
    block.no_owner = true;
    block
}

#[test]
fn a_block_without_the_statement_keeps_its_bytes() {
    let bytes = genesis().to_dag_cbor().unwrap();
    assert!(
        !bytes.windows(7).any(|window| window == b"noOwner"),
        "a block that makes no statement names no such field"
    );
    assert!(!Block::from_dag_cbor(&bytes).unwrap().no_owner);
}

#[test]
fn the_statement_is_the_key_no_owner_set_to_true_between_links_and_signature() {
    let bytes = stated().to_dag_cbor().unwrap();
    let at = bytes
        .windows(7)
        .position(|window| window == b"noOwner")
        .expect("the statement is written");
    // A seven-byte text key, then the simple value true.
    assert_eq!(bytes[at - 1], 0x67);
    assert_eq!(bytes[at + 7], 0xf5);
    // The map now holds two entries: `delta` first (shorter key), then it.
    assert_eq!(bytes[0], 0xa2);
    assert_eq!(&bytes[1..7], b"\x65delta");
    assert_eq!(Block::from_dag_cbor(&bytes).unwrap(), stated());
}

#[test]
fn the_statement_changes_the_cid_and_the_signed_bytes() {
    let plain = genesis();
    let stated = stated();
    assert_ne!(plain.to_dag_cbor().unwrap(), stated.to_dag_cbor().unwrap());
    assert_ne!(
        plain.generate_cid().unwrap(),
        stated.generate_cid().unwrap()
    );
}

#[test]
fn a_false_statement_on_the_wire_is_refused() {
    let mut bytes = stated().to_dag_cbor().unwrap();
    let at = bytes
        .windows(7)
        .position(|window| window == b"noOwner")
        .unwrap();
    bytes[at + 7] = 0xf4;
    let error = Block::from_dag_cbor(&bytes).unwrap_err().to_string();
    assert!(error.contains("noOwner is written only as true"), "{error}");
}

#[test]
fn only_a_documents_first_block_states_no_owner() {
    assert!(stated().states_no_owner());
    assert!(!genesis().states_no_owner());

    let parent = genesis().generate_cid().unwrap();
    let mut update = stated();
    update.heads = Some(vec![parent]);
    assert!(!update.states_no_owner(), "a later change states nothing");

    let mut field = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "name".to_owned(),
            priority: 1,
            collection_version_id: "bafyversion".to_owned(),
            data: vec![1],
        }),
        Vec::new(),
        Vec::new(),
    );
    field.no_owner = true;
    assert!(!field.states_no_owner(), "a field block states nothing");
}
