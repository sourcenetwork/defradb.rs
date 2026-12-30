use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str =
    "crates/database/db/src/read/versioned.rs get_documents_at_collection_cid, find_block";
const CASE: &str = "tools/integration-test/tests/testo/query/simple/snapshot_read.rs a_broken_collection_head_does_not_shorten_the_snapshot; crates/database/db/tests/read/snapshot_read.rs a_failed_snapshot_read_never_looks_like_a_membership_filter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "A failed snapshot read is not an absent document",
        name: "A failed snapshot read is not an absent document",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "SnapshotReadFailure.complete / restricted / noLoss",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "A failed snapshot read is not an absent document",
        name: "INV_Snapshot",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_SnapshotReadFailure_{Green,Red_head,Red_discover,Red_reload,Red_Decode,Red_Filter,Red_Partial,Red_Overread,Red_Absent}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
