use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-core";
const ANCHOR: &str = "crates/foundation/defra-core/src/types.rs new, from_str, deserialize";
const CASES: &str =
    "crates/foundation/defra-core/src/types.rs checked_spellings_share_one_document_id";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CheckedDocumentId",
        name: "equivalent / distinct / invalid",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CheckedDocumentId.equivalent / CheckedDocumentId.distinct / CheckedDocumentId.invalid",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CheckedDocumentId",
        name: "INV_Identity",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CheckedDocumentId_{Green,Red_New,Red_Parse,Red_Json,Red_Invalid,Red_Collapse,Red_Output,Red_Unchecked}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
