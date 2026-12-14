use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (sync queries and their trees), storage (their keys)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Writes note a document in each active query's log at the one place
        // a document's heads change, reading the registrations validated.
        // Two drains plan pages on a snapshot and apply them only if the root
        // record's generation, which every applied page and every backfill
        // restart moves, is the one they planned against. A migration flips
        // whether a document matches without a note and restarts the
        // backfills. Document contents and the filter are abstracted to
        // "matches or not"; heads are a version counter per document.
        family: "Sync query trees",
        name: "INV_TreeExact / INV_MemberMatchesTree: once nothing is owed, each query's tree holds exactly the live matching documents at their heads, and the member index names exactly the tree's documents",
        axis: Tla,
        anchor: "crates/database/db/src/sync_query/note.rs note; crates/database/db/src/block/heads/document.rs commit; crates/database/db/src/sync_query/drain/plan.rs plan; crates/database/db/src/sync_query/drain/resolve.rs resolve; crates/database/db/src/sync_query/drain/apply.rs prepare, apply; crates/database/db/src/sync_query/record.rs RootRecord::moved_to; crates/database/db/src/sync_query/version.rs restart_backfills; crates/database/db/src/sync_query/registry.rs Registry::load; crates/database/db/src/sync_query/api.rs DB::add_sync_query, DB::remove_sync_query",
        model_ref: "MC_QueryTreeMaintenance_Green.cfg (GREEN) / MC_QueryTreeMaintenance_{Red_OweOnPersistOnly,Red_SharedLog,Red_NoMemberIndex,Red_RegistrationUnvalidated,Red_NoGeneration,Red_NoRestart,Red_RestartKeepsGeneration}.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sync_query/tree_merge.rs a_merge_that_changes_only_the_heads_updates_the_entry; crates/database/db/tests/sync_query/tree.rs a_write_that_read_the_registrations_before_a_registration_runs_again, delete_purge_and_truncate_take_documents_out, the_documents_that_existed_at_registration_are_backfilled_after_a_restart, switching_the_active_version_backfills_again_and_keeps_the_filtered_fields",
    },
    Property {
        // Bytes are naturals and a varint length is one token: LEB128 is
        // self-delimiting. SHA-256 is trusted collision-free, and an object's
        // entries arrive sorted by key, as `canonical` writes them.
        family: "Sync query trees",
        name: "leaf_injective / idInput_injective / enc_injective: a leaf value names one head list, the ID's preimage one (collection, filter), and the canonical bytes one filter",
        axis: Lean,
        anchor: "crates/database/db/src/sync_query/leaf.rs leaf_value, put_framed; crates/database/db/src/sync_query/id.rs QueryId::of, canonical",
        model_ref: "SyncQueryEncoding (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/sync_query/register.rs two_nodes_give_one_query_the_same_id_whatever_its_key_order",
    },
];
