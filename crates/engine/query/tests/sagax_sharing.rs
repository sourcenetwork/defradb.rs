//! The message a node tells its peers about a compiled query shape, and which plan events it tells.

use proptest::prelude::*;
use query::sagax_bridge::sharing::{
    decode_shared_plan, encode_shared_plan, should_share, MAX_SHARED_PLAN_BYTES, SHARED_PLAN_FORMAT,
};
use sagax::PlanEventKind;

const KINDS: [PlanEventKind; 4] = [
    PlanEventKind::Lowered,
    PlanEventKind::Compiled,
    PlanEventKind::LoadedFromDisk,
    PlanEventKind::ImportedFromPeer,
];

proptest! {
    #[test]
    fn a_plan_survives_the_message(plan in proptest::collection::vec(any::<u8>(), 1..2048)) {
        let message = encode_shared_plan(&plan).unwrap();
        prop_assert_eq!(message[0], SHARED_PLAN_FORMAT);
        prop_assert_eq!(decode_shared_plan(&message), Some(plan.as_slice()));
    }

    #[test]
    fn what_decodes_was_encoded(message in proptest::collection::vec(any::<u8>(), 0..64)) {
        if let Some(plan) = decode_shared_plan(&message) {
            let again = encode_shared_plan(plan);
            prop_assert_eq!(again.as_deref(), Some(message.as_slice()));
        }
    }

    #[test]
    fn another_format_is_refused(
        format in any::<u8>().prop_filter("the known format", |f| *f != SHARED_PLAN_FORMAT),
        plan in proptest::collection::vec(any::<u8>(), 1..64),
    ) {
        let mut message = vec![format];
        message.extend(plan);
        prop_assert_eq!(decode_shared_plan(&message), None);
    }
}

#[test]
fn an_empty_message_or_plan_is_refused() {
    assert_eq!(encode_shared_plan(&[]), None);
    assert_eq!(decode_shared_plan(&[]), None);
    assert_eq!(decode_shared_plan(&[SHARED_PLAN_FORMAT]), None);
}

#[test]
fn the_largest_message_is_the_limit() {
    let fits = vec![7u8; MAX_SHARED_PLAN_BYTES - 1];
    let message = encode_shared_plan(&fits).unwrap();
    assert_eq!(message.len(), MAX_SHARED_PLAN_BYTES);
    assert_eq!(decode_shared_plan(&message), Some(fits.as_slice()));

    assert_eq!(encode_shared_plan(&vec![7u8; MAX_SHARED_PLAN_BYTES]), None);
    let mut over = vec![SHARED_PLAN_FORMAT];
    over.extend(vec![7u8; MAX_SHARED_PLAN_BYTES]);
    assert_eq!(decode_shared_plan(&over), None);
}

#[test]
fn only_a_compiled_shape_the_node_ran_is_told() {
    for kind in KINDS {
        for exec_count in [0, 1, 2, u64::MAX] {
            assert_eq!(
                should_share(kind, exec_count),
                kind == PlanEventKind::Compiled && exec_count > 0,
                "{kind:?} after {exec_count} runs"
            );
        }
    }
}
