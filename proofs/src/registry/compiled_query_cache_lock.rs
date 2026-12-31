use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-node, db, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Closing a node releases the compiled-queries directory before it returns, so a reopen in
        // the same process never finds it locked while the runtime that held it is still alive.
        // That is #4109, where close returned while the runtime still held the cache and the lock
        // went only with the drop. A close that meets a job still holding the store is handed to
        // that job and reported as failed, never as done; `CompiledQueryShutdown.tla` models
        // the bounded waits for the job round, the short one and the pool's, that come first.
        family: "Compiled query cache lock",
        name: "INV_ReopenFindsLockFree",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/lib.rs Node::teardown; crates/entry-points/cli/src/commands/start/run.rs Node::run_until; crates/engine/query/src/sagax_bridge/mod.rs SagaxRuntime::close; crates/database/db/src/compiled_queries/mod.rs CompiledQueries::start, CompiledQueries::into_task",
        model_ref: "CompiledQueryCacheLock_{Green,Red_ReleaseAfterClose,Red_HandOffIsSuccess}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/entry-points/defra-node/tests/compiled_query_release.rs a_reopened_node_always_finds_its_compiled_query_directory_free; tools/integration-test/tests/testo/node/compiled_queries.rs a_closed_node_leaves_its_compiled_query_directory_free; crates/database/db/tests/compiled_queries.rs a_close_succeeds_only_once_the_cache_directory_is_free",
    },
    Property {
        // The lock belongs to the cache, never to the process or to the runtime value that happens
        // to hold it: it is held exactly while one cache owns the directory, and dropping an
        // earlier runtime never frees a directory a later node took.
        family: "Compiled query cache lock",
        name: "INV_AtMostOneOwner",
        axis: Tla,
        anchor: "crates/database/db/src/compiled_queries/mod.rs CompiledQueries::into_task; crates/engine/query/src/sagax_bridge/mod.rs SagaxRuntime::close",
        model_ref: "CompiledQueryCacheLock_{Green,Red_ReleaseAfterClose}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/entry-points/defra-node/tests/compiled_query_release.rs a_reopened_node_always_finds_its_compiled_query_directory_free",
    },
    Property {
        // Dropping the runtime an earlier node lived in frees only the cache that runtime holds;
        // a later node's directory, still locked and serving, is left alone.
        family: "Compiled query cache lock",
        name: "INV_SecondKeepsItsLock",
        axis: Tla,
        anchor: "crates/database/db/src/compiled_queries/mod.rs CompiledQueries::into_task; crates/engine/query/src/sagax_bridge/mod.rs SagaxRuntime::close",
        model_ref: "CompiledQueryCacheLock_{Green,Red_DropFreesSecondCache}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/entry-points/defra-node/tests/compiled_query_release.rs a_reopened_node_always_finds_its_compiled_query_directory_free",
    },
];
