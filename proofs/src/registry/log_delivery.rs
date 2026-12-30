use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/logging/mod.rs finish, log_layer";
const CASES: &str = "crates/entry-points/cli/tests/unit/log_output.rs failed_log_writes_report_once_without_changing_the_result";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LogDelivery",
        name: "sticky / success / silent",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LogDelivery.sticky / LogDelivery.success / LogDelivery.silent",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LogDelivery",
        name: "INV_Log",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LogDelivery_{Green,Red_Json,Red_Text,Red_Stdout,Red_Stderr,Red_Reset,Red_Repeat,Red_Spurious,Red_Status,Red_Recurse,Red_Payload}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
