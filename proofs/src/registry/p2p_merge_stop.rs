use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers, storage, db, p2p-adapter, p2p";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // P2P's shutdown stops every merge its replication handed to the worker
    // pool, queued ones included, and waits for them before the database
    // starts to close; a stopped merge rolls back and keeps its block's
    // pending record, so the next start merges it again. A stop never cuts a
    // committed merge's post-commit work off: the commit holds its member's
    // commit fence until that work ended.
    family: "P2P merge stop",
    name: "INV_HeldMergeEndsBeforeClose / INV_NothingLost / INV_CommittedWorkCompletes / INV_NoMergeAfterStoreClose / LIVE_ShutdownTerminates: no merge P2P started is running when the database starts to close, a stopped merge leaves its block pending, a committed merge's post-commit work runs to its end, none runs once the store closed, shutdown returns",
    axis: Tla,
    anchor: "crates/foundation/workers/src/stop_group.rs StopGroup, Member::run, CommitFence::hold; crates/engine/storage/src/backends/regolith/retry.rs transact; crates/engine/storage/src/backends/regolith/transaction.rs RegolithTxn::commit; crates/database/db/src/merge/pooled.rs PooledMergeHandler::stop_group, PooledMergeHandler::on_pool, PooledMergeHandler::handle_block_batch; crates/surfaces/p2p-adapter/src/pinc_peer/shutdown.rs PincPeerShutdown::shutdown; crates/surfaces/p2p-adapter/src/pinc_peer/peer.rs PincPeer::start; crates/database/p2p/src/sync/replication/handlers.rs",
    model_ref: "MC_P2PMergeStop_{Green,Red_RunsToItsEnd,Red_NoWait,Red_QueuedUncounted,Red_RecordDropped,Red_StopCutsPostCommit}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/net/p2p_merge_shutdown.rs a_replicated_merge_held_at_shutdown_ends_before_the_close_and_merges_after_a_restart; crates/entry-points/defra-node/tests/integration/p2p_merge_shutdown.rs shutdown_ends_a_replication_merge_held_in_a_validator_before_the_close; crates/engine/storage/src/backends/regolith/post_commit.rs a_stop_waits_for_a_durable_retry_commits_post_commit_work, a_stop_waits_for_a_durable_commits_post_commit_work; crates/foundation/workers/src/stop_group.rs a_stopped_member_ends_its_job_and_the_group_empties, a_stop_waits_for_a_held_commit_fence_and_ends_the_job_once_it_is_let_go",
}];
