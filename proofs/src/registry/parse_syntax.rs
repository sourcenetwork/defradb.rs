use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/protocol.rs DefraQueryParser::parse_sql";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/prepared.rs syntax_errors_stop_the_group_before_parse_complete";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ParseSyntax",
        name: "rejected / skipped / retry",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ParseSyntax.rejected / ParseSyntax.skipped / ParseSyntax.retry",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ParseSyntax",
        name: "INV_Parse",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ParseSyntax_{Green,Red_Accept,Red_Empty,Red_Slot,Red_Store,Red_Ack,Red_Skip,Red_Stuck}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
