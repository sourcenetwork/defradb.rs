use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "lens";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Optional private lens pools",
        name: "INV_FeedWake",
        axis: Tla,
        anchor: "crates/foundation/lens/src/feed.rs SlotStream::poll_next, LensFeed::push",
        model_ref: "MC_LensFeedWake_{Green,Red_NoSignal}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/lens_pooling.rs a_long_streaming_pipeline_keeps_working",
    },
    Property {
        family: "Optional private lens pools",
        name: "INV_Exclusive / INV_Retained / INV_Once / INV_Stacks / INV_Table / INV_Ticks",
        axis: Tla,
        anchor: "crates/foundation/lens/src/engine/pool/mod.rs PoolLeases::claim; crates/foundation/lens/src/engine/call/stream.rs start, CallStream::finish; crates/foundation/lens/src/engine/clock.rs EpochTick::tick",
        model_ref: "MC_LensPool_{Green,Red_Exclusive,Red_Retain,Red_Replay,Red_Stacks,Red_Allocator,Red_Table,Red_Ticks}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "crates/foundation/lens/src/engine/pool/tests.rs private_pool_runs_nested_alloc_and_falls_back_while_busy, reentrant_allocators_and_growing_tables_stay_on_demand; tools/integration-test/tests/testo/collection_version/lens_pooling.rs compatible_lenses_migrate_documents, extra_memories_keep_working, growing_tables_keep_working, a_long_streaming_pipeline_keeps_working",
    },
    Property {
        family: "Optional private lens pools",
        name: "unsupported_falls_back / busy_falls_back / stream_falls_back / two_stacks / no_host_reentry / table_bound / bounded_cache / feed_ready_bound",
        axis: Lean,
        anchor: "crates/foundation/lens/src/engine/pool/eligibility.rs eligible; crates/foundation/lens/src/engine/pool/mod.rs PoolLeases::claim, PoolManager::prepare; crates/foundation/lens/src/feed.rs SlotStream::poll_next, LensFeed::push",
        model_ref: "LensPool (lake build); Wasmtime resource accounting and the parser's validated call graph remain external boundaries",
        tiers: &[Boundary],
        bound_by: "",
    },
];
