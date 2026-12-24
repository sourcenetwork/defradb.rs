use std::collections::BTreeMap;

use ipld_core::ipld::Ipld;

use super::cid;
use crate::view_block::{member_entry, ReadHeads};

fn heads(fields: &[(&str, &[u8])]) -> ReadHeads {
    ReadHeads {
        fields: fields
            .iter()
            .map(|(name, seeds)| {
                (
                    name.to_string(),
                    seeds.iter().map(|seed| cid(*seed)).collect(),
                )
            })
            .collect(),
    }
}

#[test]
fn the_leaf_map_is_what_the_dag_cbor_library_writes() {
    let read = heads(&[("name", &[2, 1]), ("age", &[3]), ("email", &[])]);
    let ours = read.encode().expect("encodes");
    let mut map = BTreeMap::new();
    map.insert(
        "name".to_string(),
        Ipld::List(vec![Ipld::Link(cid(1)), Ipld::Link(cid(2))]),
    );
    map.insert("age".to_string(), Ipld::List(vec![Ipld::Link(cid(3))]));
    map.insert("email".to_string(), Ipld::List(Vec::new()));
    let library = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("encodes");
    assert_eq!(ours, library);
}

#[test]
fn heads_given_in_any_order_or_twice_hash_the_same() {
    let once = heads(&[("name", &[1, 2])]);
    let shuffled = heads(&[("name", &[2, 1, 2])]);
    assert_eq!(once.leaf_hash().unwrap(), shuffled.leaf_hash().unwrap());
}

#[test]
fn a_moved_head_or_another_field_changes_the_leaf() {
    let base = heads(&[("name", &[1])]).leaf_hash().unwrap();
    assert_ne!(base, heads(&[("name", &[2])]).leaf_hash().unwrap());
    assert_ne!(
        base,
        heads(&[("name", &[1]), ("age", &[])]).leaf_hash().unwrap()
    );
}

#[test]
fn a_member_entry_is_the_doc_bytes_and_the_leaf_hash() {
    let read = heads(&[("name", &[1])]);
    let (key, value) = member_entry([7; 16], &read).unwrap();
    assert_eq!(key, vec![7; 16]);
    assert_eq!(value, read.leaf_hash().unwrap().to_vec());
}
