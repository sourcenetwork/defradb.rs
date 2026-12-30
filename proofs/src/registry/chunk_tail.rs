use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/stores/datastore.rs extra_chunks, DatastoreTxn::put_chunked";
const CASES: &str = "crates/engine/storage/src/stores/datastore.rs the_cleanup_tail_starts_after_the_last_written_chunk";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Datastore cleanup cannot remove new chunks",
        name: "disjoint / full / last",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ChunkTail.disjoint / ChunkTail.full / ChunkTail.last",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Datastore cleanup cannot remove new chunks",
        name: "INV_Chunks",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ChunkTail_{Green,Red_Byte,Red_Cap,Red_Last,Red_Late}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
