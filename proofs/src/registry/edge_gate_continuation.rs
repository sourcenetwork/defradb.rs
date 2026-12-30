use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "edge, net (#2546)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Edge gate continuation",
        name: "Packed permits: count / refused / idle / live / release",
        axis: Lean,
        anchor: "crates/foundation/edge/src/gate.rs Gate::acquire, Gate::close, Gate::in_flight, Permit::drop",
        model_ref: "EdgeGateContinuation.count / EdgeGateContinuation.refused / EdgeGateContinuation.idle / EdgeGateContinuation.live / EdgeGateContinuation.release",
        tiers: &[Contract],
        bound_by: "crates/foundation/edge/src/gate.rs a_refused_spawn_cannot_admit_a_continuation",
    },
    Property {
        family: "Edge gate continuation",
        name: "INV_NothingAfterDrain / INV_InFlightContinues / INV_NoContinuationWhenIdle / LIVE_DrainEndsOnceRetriesStop / LIVE_DrainReturns: only held permits authorize work and delay the drain",
        axis: Tla,
        anchor: "crates/foundation/edge/src/gate.rs Gate::admit, Gate::admit_continuation, Gate::drained; crates/foundation/edge/src/handle.rs Edge::spawn_continuation, drain_gate; crates/building-blocks/net/src/rt.rs ClientExecutor::execute",
        model_ref: "MC_EdgeGateContinuation_{Green,Green_Deadline,Red_PlainSpawn,Red_NoSeal,Red_NoCas,Red_NoRefuse,Red_RetryStorm,Red_Provisional}.cfg",
        tiers: &[Boundary, Contract],
        bound_by: "crates/foundation/edge/src/gate.rs a_refused_spawn_cannot_admit_a_continuation; crates/foundation/edge/tests/continuation.rs a_continuation_is_admitted_after_close_while_admitted_work_runs, a_continuation_is_refused_after_close_when_nothing_is_in_flight, the_drain_waits_for_a_running_continuation, a_continuation_is_refused_after_the_drain_completed_even_with_plain_spawns_racing, a_request_in_flight_opens_its_connection_while_its_scope_drains, a_request_in_flight_opens_its_connection_while_the_runtime_shuts_down; crates/building-blocks/net/tests/server.rs a_closing_client_finishes_the_request_in_flight_and_frees_its_idle_connections, a_request_in_flight_at_close_opens_a_fresh_connection_and_finishes",
    },
];
