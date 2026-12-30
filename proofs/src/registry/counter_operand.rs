use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "crdt";
const ANCHOR: &str = "crates/building-blocks/crdt/src/field/counter.rs block_data / decode / merge";
const CASES: &str = "crates/building-blocks/crdt/tests/integration/field_contract.rs integer_increments_round_trip_at_the_float_counter_width";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Integer increments on floating counters",
        name: "replay / nativeBytes / sameBytes",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CounterOperand.replay / CounterOperand.nativeBytes / CounterOperand.sameBytes",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Integer increments on floating counters",
        name: "INV_Replay",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CounterOperand_{Green,Red_Int,Red_Native,Red_Sum}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
