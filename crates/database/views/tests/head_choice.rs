//! The head choice (`ViewHeadChoice`): the head furthest along in the
//! group's history, then the greater CID as binary bytes, whatever order the
//! heads are listed in; and heads with the same members, which do not compete
//! (`ViewGroupMergeEquivalence`).

use cid::Cid;
use views::single::{choose_head, competing, equivalent_heads, named_heads, Head};

fn cid(seed: u8) -> Cid {
    let digest = cid::multihash::Multihash::<64>::wrap(0x12, &[seed; 32]).unwrap();
    Cid::new_v1(0x71, digest)
}

fn head(seed: u8, priority: u64, root: u8) -> Head {
    Head {
        cid: cid(seed),
        priority,
        root: Some(cid(root)),
    }
}

/// Every order of `heads`.
fn orders(heads: &[Head]) -> Vec<Vec<Head>> {
    if heads.len() <= 1 {
        return vec![heads.to_vec()];
    }
    let mut all = Vec::new();
    for index in 0..heads.len() {
        let mut rest = heads.to_vec();
        let first = rest.remove(index);
        for mut order in orders(&rest) {
            order.insert(0, first.clone());
            all.push(order);
        }
    }
    all
}

#[test]
#[mantra_macros::req_test("defra.view.sync.merge.head_choice")]
fn the_head_furthest_along_wins_then_the_greater_binary_cid_in_any_order() {
    let heads = [head(1, 2, 10), head(2, 2, 11), head(3, 1, 12)];
    let greater = if cid(1).to_bytes() > cid(2).to_bytes() {
        cid(1)
    } else {
        cid(2)
    };
    for order in orders(&heads) {
        assert_eq!(choose_head(&order).unwrap().cid, greater, "{order:?}");
    }
    let further = [head(3, 3, 12), head(1, 2, 10), head(2, 2, 11)];
    for order in orders(&further) {
        assert_eq!(choose_head(&order).unwrap().cid, cid(3));
    }
    assert_eq!(choose_head(&[]), None);
}

#[test]
#[mantra_macros::req_test("defra.view.sync.merge.equivalent")]
fn heads_with_the_same_members_are_equivalent_and_do_not_split_the_group() {
    let one_at_a_time = head(1, 3, 10);
    let together = head(2, 2, 10);
    let other = head(3, 2, 11);
    assert!(equivalent_heads(&one_at_a_time, &together));
    assert!(!equivalent_heads(&one_at_a_time, &other));
    assert!(!competing(&[one_at_a_time.clone(), together.clone()]));
    assert!(competing(&[one_at_a_time.clone(), together, other]));
    assert!(!competing(&[one_at_a_time]));
    assert!(!competing(&[]));
}

#[test]
fn a_version_over_too_many_heads_names_the_best_and_leaves_the_rest() {
    for heads in orders(&[head(1, 5, 1), head(2, 7, 2), head(3, 5, 3), head(4, 2, 4)]) {
        let (named, left) = named_heads(heads.clone(), 2);
        assert_eq!(named, [head(2, 7, 2), head(3, 5, 3)]);
        assert_eq!(left, [head(1, 5, 1), head(4, 2, 4)]);
        let (named, left) = named_heads(heads.clone(), 4);
        assert_eq!((named, left), (heads, Vec::new()));
    }
}
