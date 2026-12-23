use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Closing the database while an index build waits at its build
        // gate: the wait also ends on the close, so the pool, which waits
        // for the build task, stops; the stopped build keeps its record in
        // progress, as after a crash; the next open returns without waiting
        // for it, and the node then resumes it as a task of its own, so the
        // build finishes once the gate opens.
        family: "Index build gate and close",
        name: "INV_BuiltOnlyWhenIndexed / LIVE_CloseFinishes / LIVE_BuildFinishes",
        axis: Tla,
        anchor: "crates/database/db/src/index/backfill.rs DB::backfill_batches, DB::backfill_index, DB::start_resumed_index_backfills, DB::resume_index_backfills; crates/database/db/src/database/mod.rs DB::close, DB::closing, DB::finish_open; crates/entry-points/defra-node/src/assemble.rs assemble; crates/database/db/src/index/build_gate.rs IndexBuildGate::enter",
        model_ref: "MC_IndexBuildGateClose_{Green,Red_NoRace,Red_FailOnClose,Red_Forget,Red_OpenAwaits}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // An index's create or drop waits for the task it hands the work
        // to, and that task lets go of the database before it answers. A
        // caller that then closes, drops and reopens the directory finds it
        // free even when the database has no pool whose stop waits for the task.
        family: "Index build gate and close",
        name: "INV_ReopenFindsDirectoryFree / LIVE_Reopens",
        axis: Tla,
        anchor: "crates/database/db/src/database/spawn.rs spawn_reported; crates/database/db/src/index/create.rs DB::backfill_defined_index; crates/database/db/src/index/drop.rs DB::drop_index; crates/database/db/src/index/in_txn.rs DB::create_index_in, DB::drop_index_in; crates/database/db/src/database/mod.rs DB::close",
        model_ref: "MC_DetachedReport_{Green,Green_PooledAnswerFirst,Red_AnswerFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/src/database/spawn.rs a_reported_task_lets_go_of_what_it_holds_before_its_output_arrives",
    },
];
