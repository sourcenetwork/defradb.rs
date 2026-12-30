use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = "crates/foundation/lens/src/engine/call/host.rs next";
const CASES: &str =
    "crates/foundation/lens/src/wasm/tests.rs input_allocation_uses_the_new_document_budget";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DocumentRefill",
        name: "document / ending",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "DocumentRefill.document / DocumentRefill.ending",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "DocumentRefill",
        name: "INV_Budget",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_DocumentRefill_{Green,Red_Row,Red_End,Red_Late,Red_Repeat,Red_Free}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
