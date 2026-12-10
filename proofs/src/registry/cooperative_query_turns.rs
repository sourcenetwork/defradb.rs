use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query, storage, workers";

const ANCHOR: &str = "crates/engine/query/src/plan/scan.rs ScanNode::next; crates/engine/query/src/plan/index_scan.rs IndexScanNode::next; crates/engine/query/src/doc_stream.rs DocStream::next_with_budget; crates/database/db/src/read/index_stream.rs IndexDocStream::next_with_budget; crates/database/db/src/collection/stream.rs CollectionDocStream::next_with_budget and ShortIdDocStream::next_with_budget; crates/engine/storage/src/index/iterator.rs IndexIterator::collect_all_with_budget; crates/database/db/src/read/doc.rs INDEX_SCAN_BUDGET get_by_index_scan; crates/database/db/src/read/doc/index_scan.rs get_by_index_scan_with_budget; crates/database/db/src/read/lensed/autocommit/scan.rs get_by_index_scan_inner; crates/database/db/src/read/lensed/fetcher/scan.rs get_by_index_scan_inner; crates/database/db/src/txn/owner/actor.rs own; crates/database/db/src/read/index_order.rs resolve_in_order";
const TESTS: &str = "crates/engine/query/src/plan/scan.rs a_scan_yields_even_when_it_rejects_every_row; crates/engine/query/src/plan/index_scan.rs index_scan_yields_across_successive_pulls; crates/database/db/tests/read/lensed_autocommit_stream_suite.rs next_with_budget_reaches_the_collection_stream, next_with_budget_reaches_the_short_id_stream, next_with_budget_reaches_the_index_stream; crates/database/db/tests/read/lensed_fetcher_suite.rs lensed_stream_forwards_the_scan_budget; crates/engine/storage/src/index/iterator.rs collect_all_with_budget_yields_after_a_full_slice; tools/integration-test/tests/testo/txn/cooperative.rs queued_requests_let_other_work_run_on_the_transaction_worker; crates/database/db/tests/read/index_selectivity.rs an_in_scan_yields_across_its_values, an_or_scan_yields_across_its_branches, empty_or_branches_yield_in_every_fetcher, index_resolution_shares_the_scan_budget; crates/database/db/tests/read/index_scan_budget.rs missing_in_values_yield_in_every_fetcher, nested_index_branches_share_one_poll_budget_in_every_fetcher";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Cooperative query turns",
        name: "INV_BoundedPoll",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_CooperativeQueryTurns_{Green,Red_NoPause,Red_EmptyBranches,Red_ChildReset}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Cooperative query turns",
        name: "slice_preserves_line / branch_work_is_positive / empty_results_charge_every_probe",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "CooperativeQueryTurns (lake build)",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
];
