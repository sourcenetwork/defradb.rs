use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = concat!(
    "crates/foundation/lens/src/wasm.rs add, add_with_id, register, ",
    "pipeline, list, has_transform, remove",
);
const CASES: &str = concat!(
    "crates/foundation/lens/src/wasm/tests.rs removal_observes_a_whole_registration, ",
    "a_lens_removed_during_a_call_lives_until_the_call_ends",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "TransformPublication",
        name: "agreement / held",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TransformPublication.agreement / TransformPublication.held",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "TransformPublication",
        name: "INV_Entry",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TransformPublication_{Green,Red_Explicit,Red_Derived,Red_Orphan,Red_Ghost,Red_Mismatch,Red_Cancel}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
