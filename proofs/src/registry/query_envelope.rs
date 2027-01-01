use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/commands/client/http_client/types.rs present_data, try_from";
const CASES: &str = "crates/entry-points/cli/tests/integration/query_envelope.rs client_query_requires_data_or_errors";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "QueryEnvelope",
        name: "missing / explicit / errors",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "QueryEnvelope.missing / QueryEnvelope.explicit / QueryEnvelope.errors",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "QueryEnvelope",
        name: "INV_Envelope",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_QueryEnvelope_{Green,Red_Null,Red_Empty,Red_Accept,Red_Extensions,Red_Only,Red_Partial,Red_Lose}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
