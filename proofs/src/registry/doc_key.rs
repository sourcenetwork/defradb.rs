use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str = "crates/building-blocks/document/src/doc_id.rs DocID / eq / hash";
const CASES: &str = "crates/building-blocks/document/tests/integration/doc_id_tests.rs test_doc_id_roundtrips_share_one_map_key / test_string_roundtrip / test_bytes_roundtrip";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Document ID map keys",
        name: "roundTrip / hashInput / exact",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "DocKey.roundTrip / DocKey.hashInput / DocKey.exact",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Document ID map keys",
        name: "INV_Key",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_DocKey_{Green,Red_Cid,Red_Hash,Red_Version,Red_Uuid}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
