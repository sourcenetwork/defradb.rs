use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs run";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/terminate.rs terminate_closes_without_a_client_half_close";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgFrontendTerminate",
        name: "no_read / no_reply / keep_connection",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgFrontendTerminate.no_read / PgFrontendTerminate.no_reply / PgFrontendTerminate.keep_connection",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgFrontendTerminate",
        name: "INV_EndOfStream",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgFrontendTerminate_{Green,Red_Wait,Red_Reply,Red_Close}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
