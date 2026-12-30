use crdt::field::{FieldCrdt, LwwField, MergeResult};
use document::NormalValue;

#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.verdict")]
fn the_register_verdict_reports_why_the_winner_was_kept_or_replaced() {
    use MergeResult::{Applied, RejectedLowerPriority, RejectedTieBreak};

    // These positive integers each encode as one CBOR byte, in numeric order.
    let register = |priority, value| {
        LwwField::stored("score".into(), priority, &NormalValue::Int(value)).unwrap()
    };
    for (priority, value, verdict, applied) in [
        (
            4,
            3,
            RejectedLowerPriority {
                current: 5,
                incoming: 4,
            },
            false,
        ),
        (5, 2, RejectedTieBreak, false),
        (5, 1, RejectedTieBreak, false),
        (5, 3, Applied, true),
        (6, 1, Applied, true),
    ] {
        let mut state = register(5, 2);
        let result = LwwField
            .merge(&mut state, register(priority, value))
            .unwrap();
        assert_eq!(result, verdict, "priority {priority}, value {value}");
        assert_eq!(result.was_applied(), applied);
        let winner = if applied {
            register(priority, value)
        } else {
            register(5, 2)
        };
        assert_eq!(state, winner);
    }
}
