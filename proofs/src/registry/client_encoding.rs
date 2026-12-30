use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/auth.rs on_startup";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/client_encoding.rs startup_accepts_only_utf8_client_encodings";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ClientEncoding",
        name: "advertised / refused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ClientEncoding.advertised / ClientEncoding.refused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ClientEncoding",
        name: "INV_Startup",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ClientEncoding_{Green,Red_Fallback,Red_Code,Red_Ready,Red_Open,Red_Missing,Red_Alias,Red_Case,Red_Echo}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
