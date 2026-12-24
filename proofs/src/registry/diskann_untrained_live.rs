use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN untrained live count",
        name: "INV_CounterMatchesLive — a stored untrained live count equals the live node count through concurrent inserts, replacements, deletes, legacy scan initialization and clear seeding",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/mod.rs change_untrained_live, initialize_untrained_live, insert_prepared, delete; crates/database/db/src/index/vector/index.rs seed_untrained_live; crates/database/db/src/index/vector/store/kv.rs add_aux_counter",
        model_ref: "MC_DiskAnnUntrainedLive_Green.cfg / MC_DiskAnnUntrainedLive_Green_Legacy.cfg (GREEN) / MC_DiskAnnUntrainedLive_Red_ReplaceIncrements.cfg / MC_DiskAnnUntrainedLive_Red_InitDoubleCounts.cfg / MC_DiskAnnUntrainedLive_Red_UntrackedNode.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_engine.rs seeded_kv_index_lets_concurrent_first_inserts_both_commit, seeded_kv_insert_and_delete_commute, legacy_kv_initializers_conflict_and_discard_leaves_count, legacy_kv_delete_and_replacement_initialize_the_count, a_freshly_created_diskann_index_lets_concurrent_documents_commit",
    },
    Property {
        family: "DiskANN untrained live count",
        name: "encode_untrained_live / decode_untrained_live — the big-endian eight-byte encoding round-trips, refuses wrong lengths, and decodes the seeded zero as zero",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/codec.rs UNTRAINED_LIVE, encode_untrained_live, decode_untrained_live; crates/database/db/src/index/vector/store/kv.rs add_aux_counter",
        model_ref: "DiskAnnUntrainedLive.count_round_trip / wrong_length_rejected / seed_is_zero",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_engine.rs seeded_kv_index_lets_concurrent_first_inserts_both_commit, legacy_kv_initializers_conflict_and_discard_leaves_count",
    },
];
