use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str =
    "crates/foundation/workers/src/pool/routing.rs PoolShared::key_worker, fallback";
const CASES: &str = "crates/foundation/workers/src/pool/routing.rs one_key_selection_reads_each_available_peer_once";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "KeySnapshot",
        name: "present / empty / shortened",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "KeySnapshot.present / KeySnapshot.empty / KeySnapshot.shortened",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "KeySnapshot",
        name: "INV_Peer",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_KeySnapshot_{Green,Red_Again,Red_First,Red_Foreign}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
