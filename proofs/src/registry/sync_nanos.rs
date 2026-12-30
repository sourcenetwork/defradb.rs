use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-core, ffi, defra-http";
const ANCHOR: &str = "crates/foundation/defra-core/src/duration.rs parse_go_duration / crates/entry-points/ffi/src/duration.rs parse_go_duration / crates/surfaces/http/src/validation.rs parse_timeout";
const CASES: &str = "crates/entry-points/ffi/src/duration.rs parses_go_durations / truncates_each_component_to_whole_nanoseconds_before_adding / preserves_exact_nanoseconds_across_the_signed_duration_range / crates/entry-points/ffi/src/api/sized_tests.rs a_sync_timeout_too_long_for_a_go_duration_is_the_longest_one / crates/surfaces/http/src/validation.rs timeout_accepts_gos_maximum_exactly";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Sync timeout nanoseconds",
        name: "endpoints / outside / perComponent / milliseconds",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SyncNanos.endpoints / SyncNanos.outside / SyncNanos.perComponent / SyncNanos.milliseconds",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Sync timeout nanoseconds",
        name: "INV_Nanos",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SyncNanos_{Green,Red_Carry,Red_Max,Red_Min,Red_First}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
