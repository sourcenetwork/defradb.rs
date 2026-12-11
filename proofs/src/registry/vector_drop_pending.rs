use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The DB tests exercise a cross-family page and the bulk clear. The
        // Testo case enters DropPage::run through the public drop. TLC also
        // varies the page size and starting keys; those bounds and precise
        // cursor/order traces are not checked by the fixtures.
        family: "Vector drop pending entries",
        name: "INV_OneCap / INV_ExactCount / INV_OrderedPrefix / INV_CursorResumes / INV_DoneClean — epoch keys and pending log rows share a page, resume in order, and are gone after the final page or clear",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/store/kv.rs KvNodeStore::page, KvNodeStore::remove_page, KvNodeStore::clear; crates/database/db/src/index/vector/index.rs VectorIndex::remove_page, VectorIndex::remove_all; crates/database/db/src/index/manager/index_type.rs IndexType::remove_page; crates/database/db/src/index/drop.rs DropPage::run",
        model_ref: "MC_VectorDropPending_Green.cfg / MC_VectorDropPending_Red_{SkipLog,DoubleSpend,LogOnlyCount,LogFirst,CursorTooFar,PassEpochBookmark,RouteLogToTail,ClearStopsOnFull,ZeroCap}.cfg",
        tiers: &[Contract, Boundary],
        bound_by: "crates/database/db/tests/vector/vector_collection_index.rs a_paged_drop_removes_the_pending_log_within_each_page, remove_all_removes_the_pending_log; tools/integration-test/tests/testo/vector_drop_pending.rs dropping_a_vector_index_reclaims_its_pending_entries",
    },
    Property {
        family: "Vector drop pending entries",
        name: "INV_KeepHead / INV_KeepOtherIndex — reclaiming a vector build does not touch its log head or any key in another index",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/store/kv.rs KvNodeStore::remove_page; crates/database/db/src/index/drop.rs DropPage::run; crates/engine/storage/src/keys/datastore/vector_index_key.rs vector_pending_log",
        model_ref: "MC_VectorDropPending_Green.cfg / MC_VectorDropPending_Red_{RewindHead,WrongIndex}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/vector_drop_pending.rs dropping_a_vector_index_reclaims_its_pending_entries",
    },
    Property {
        // Regolith's cost is per requested position; the fixtures do not
        // inspect truncate ranges or establish progress under fair scheduling.
        family: "Vector drop pending entries",
        name: "INV_SparseRuns / INV_ContinuesWithWork / PROP_Finishes — truncation does not spend deletes on holes, a page that continues makes progress, and a worker that keeps taking pages finishes",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/store/kv.rs KvNodeStore::remove_page, KvNodeStore::clear; crates/database/db/src/index/drop.rs DB::remove_dropped_entries; crates/engine/storage/src/backends/regolith/transaction.rs RegolithTxn::truncate_log",
        model_ref: "MC_VectorDropPending_Green.cfg / MC_VectorDropPending_Red_{SparseSpan,ClearRetriesEmpty}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Vector drop pending entries",
        name: "page_is_ordered_prefix / page_within_cap — the two scans together take the first keys in epoch-then-log order without exceeding their shared cap",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/store/kv.rs KvNodeStore::page, KvNodeStore::remove_page; crates/database/db/src/index/vector/index.rs VectorIndex::remove_page",
        model_ref: "VectorDropPending.page_is_ordered_prefix / page_within_cap",
        tiers: &[Contract, Boundary],
        bound_by: "crates/database/db/tests/vector/vector_collection_index.rs a_paged_drop_removes_the_pending_log_within_each_page",
    },
    Property {
        family: "Vector drop pending entries",
        name: "runs_delete_only_selected_positions / sparse_page_work_within_cap — inclusive runs cover exactly the picked rows, so even sparse pages spend at most their cap",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/store/kv.rs KvNodeStore::remove_page; crates/engine/storage/src/backends/regolith/transaction.rs RegolithTxn::truncate_log",
        model_ref: "VectorDropPending.runs_delete_only_selected_positions / sparse_page_work_within_cap",
        tiers: &[Boundary],
        bound_by: "",
    },
];
