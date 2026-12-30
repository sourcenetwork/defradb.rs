use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/routing.rs PoolShared::reroute";
const CASES: &str = "crates/foundation/workers/src/pool/tests.rs an_unkeyed_move_tries_another_peer_when_the_lightest_has_no_bytes";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PeerCapacity",
        name: "retry / preferred / affinity",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PeerCapacity.retry / PeerCapacity.preferred / PeerCapacity.affinity",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PeerCapacity",
        name: "INV_Move",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PeerCapacity_{Green,Red_Skip,Red_Split,Red_Lose,Red_Twice}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
