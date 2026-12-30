use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/config/mod.rs Config::load_from_file; crates/entry-points/cli/src/main.rs run";
const CASES: &str = "crates/entry-points/cli/tests/integration/config_tests.rs a_postgres_address_warns_only_when_this_build_cannot_serve_it";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Configured PostgreSQL listeners are retained or diagnosed",
        name: "supported / unavailable / quiet",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgListener.supported / PgListener.unavailable / PgListener.quiet",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Configured PostgreSQL listeners are retained or diagnosed",
        name: "INV_Listener",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_PgListener_{Green,Red_Silent,Red_Empty,Red_Supported,Red_Drop,Red_Duplicate}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
