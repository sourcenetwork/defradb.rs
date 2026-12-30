use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/client/document.rs DocumentUpdateArgs, DocumentDeleteArgs";
const CASES: &str = "crates/entry-points/cli/tests/integration/client_tests.rs document_writes_reject_conflicting_selectors";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliWriteSelector",
        name: "conflict / single / missing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliWriteSelector.conflict / CliWriteSelector.single / CliWriteSelector.missing",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliWriteSelector",
        name: "INV_WriteSelector",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliWriteSelector_{Green,Red_Update,Red_Delete,Red_Order,Red_Empty,Red_Swap,Red_Send}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
