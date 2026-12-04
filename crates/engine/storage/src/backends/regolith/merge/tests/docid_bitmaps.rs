use regolith::MergeOperator;

use crate::merge::docid_bitmap::{live_documents, mark_deleted, mark_live};
use crate::merge::DefraMergeOperator;

#[test]
fn bitmap_operands_touch_every_part_and_fold() {
    let operand = mark_live(7);
    let operator = DefraMergeOperator::default();
    for parts in [&[][..], &[0], &[1, 7]] {
        assert!(operator.touches(b"d/docid-bitmap/1/", &operand, parts));
    }
    assert!(operator
        .partial_merge(b"d/docid-bitmap/1/", &mark_live(7), &mark_deleted(8))
        .is_some());
}

#[test]
fn deleted_bits_win_over_live_bits_in_any_order() {
    let operator = DefraMergeOperator::default();
    let forward = operator
        .full_merge(
            b"d/docid-bitmap/1/",
            None,
            &[&mark_live(3), &mark_deleted(3)],
        )
        .unwrap();
    let reverse = operator
        .full_merge(
            b"d/docid-bitmap/1/",
            None,
            &[&mark_deleted(3), &mark_live(3)],
        )
        .unwrap();
    assert_eq!(forward, reverse);
    assert!(!live_documents(Some(&forward)).unwrap().contains(3));
}
