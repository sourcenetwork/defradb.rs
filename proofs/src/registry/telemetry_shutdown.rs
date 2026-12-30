use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "telemetry";
const ANCHOR: &str =
    "crates/building-blocks/telemetry/src/handle.rs shutdown_providers, report_shutdown";
const CASES: &str = "crates/building-blocks/telemetry/src/handle/tests.rs provider_failures_are_reported_independently, repeated_shutdown_is_distinct_from_failure, disabled_telemetry_has_no_diagnostics";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "TelemetryShutdown",
        name: "meter_error / tracer_error / repeated / quiet",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TelemetryShutdown.meter_error / TelemetryShutdown.tracer_error / TelemetryShutdown.repeated / TelemetryShutdown.quiet",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "TelemetryShutdown",
        name: "INV_ShutdownReports",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TelemetryShutdown_{Green,Red_Meter,Red_Tracer,Red_Swap,Red_Skip,Red_Repeat,Red_Noise}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
