use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The receive gate: a replication filter asked when a push arrives,
        // before its head is stored, and again on a fetched CAR, before it is
        // imported; the merge asks again as the backstop.
        family: "Receive gate",
        name: "INV_ArrivalRefusalStoresNothing / INV_FetchRefusalImportsNothing / INV_RefusedNeverMerged / INV_KeptIsKept",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_arrival, SyncCoordinator::gate_fetched; crates/database/db/src/receive_gate.rs DbReceiveGate::allows",
        model_ref: "MC_ReceiveGate_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The sync status's `receive_gate_refusals` counts a refusal only once
        // it is settled, so a client waiting on the count checks a done refusal.
        family: "Receive gate",
        name: "INV_CountedIsSettled",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_arrival, SyncCoordinator::gate_fetched; crates/database/p2p/src/sync/manager/diagnostics.rs SyncDiagnostics::record_receive_gate_refusal",
        model_ref: "MC_ReceiveGate_{Green,Red_CountChecks,Red_CountUndischarged}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A signed-only node refuses an unsigned document of a collection
        // under a policy when its push arrives, before the filter is asked:
        // nothing is stored or fetched, the sender is answered with the
        // refusal and the node counts it.
        family: "Receive gate",
        name: "INV_UnsignedStoresNothing / INV_UnsignedRefusalAnsweredAndCounted",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::arrival_refusal; crates/database/p2p/src/sync/coordinator/event_handler/pushlog.rs build_pushlog_reply; crates/database/db/src/receive_gate.rs DbReceiveGate::refusal; crates/database/db/src/merge/unsigned.rs refuses_unsigned",
        model_ref: "MC_ReceiveGate_{Green,Red_UnsignedThrough}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/tests/unit/arrival_refusal.rs a_two_stream_push_refused_as_unsigned_is_answered_and_counted, a_pushlog_request_refused_as_unsigned_is_answered_and_counted, a_gossip_head_refused_as_unsigned_is_dropped_and_counted, a_push_the_gate_does_not_refuse_is_handled_as_before; crates/database/db/tests/merge/receive_gate.rs a_signed_only_gate_refuses_an_unsigned_head_of_a_policy_collection, a_gate_that_is_not_signed_only_refuses_no_unsigned_head",
    },
    Property {
        // gate_fetched judges only roots with a resident pending record. Pulls
        // and expired unacknowledged entries take the Walk path: their CAR is
        // imported unchecked and refused at merge.
        family: "Receive gate",
        name: "INV_FetchRefusalImportsNothing holds for pushed roots only",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_fetched",
        model_ref: "MC_ReceiveGate_Green.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
