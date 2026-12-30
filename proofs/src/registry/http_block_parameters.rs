use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str =
    "crates/surfaces/http/src/handlers/block.rs verify_signature, VerifySignatureParams";
const CASES: &str = "crates/surfaces/http/tests/integration/block_query_params.rs missing_verification_parameters_return_json, required_parameters_reach_the_block_client";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpBlockParameters",
        name: "missing_cid / missing_key / complete",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpBlockParameters.missing_cid / HttpBlockParameters.missing_key / HttpBlockParameters.complete",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpBlockParameters",
        name: "INV_RequiredParameters",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpBlockParameters_{Green,Red_Type,Red_Text,Red_Call}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
