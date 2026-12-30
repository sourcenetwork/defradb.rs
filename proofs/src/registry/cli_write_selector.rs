use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/client/document.rs DocumentUpdateArgs, DocumentDeleteArgs";
const CASES: &str = concat!(
    "tools/integration-test/tests/testo/node/client_write.rs ",
    "document_writes_require_one_selector, document_writes_use_the_selected_target",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliWriteSelector",
        name: "conflict / single / missing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliWriteSelector.conflict / CliWriteSelector.single / CliWriteSelector.missing",
        tiers: &[Tier::Boundary],
        bound_by: CASES,
    },
    Property {
        family: "CliWriteSelector",
        name: "INV_WriteSelector",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliWriteSelector_{Green,Red_Update,Red_Delete,Red_Order,Red_Empty,Red_Swap,Red_Send}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: CASES,
    },
];
