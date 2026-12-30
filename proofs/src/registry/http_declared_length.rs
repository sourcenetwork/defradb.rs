use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "net";
const ANCHOR: &str = "crates/building-blocks/net/src/http/response.rs content_length, chunk";
const CASES: &str =
    "crates/building-blocks/net/tests/client.rs declared_length_is_stable_across_reads_and_head";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpDeclaredLength",
        name: "drain / head / unknown",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "HttpDeclaredLength.drain / HttpDeclaredLength.head / HttpDeclaredLength.unknown",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpDeclaredLength",
        name: "INV_Total",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpDeclaredLength_{Green,Red_Hint,Red_Body,Red_Guess,Red_Omit}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
