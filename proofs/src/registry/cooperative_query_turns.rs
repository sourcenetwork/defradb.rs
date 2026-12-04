use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query, workers";

const ANCHOR: &str = "crates/engine/query/src/plan/scan.rs ScanNode::next; crates/engine/query/src/plan/index_scan.rs IndexScanNode::next; crates/engine/query/src/doc_stream.rs DocStream::next_with_budget; crates/database/db/src/read/index_stream.rs IndexDocStream::next_with_budget; crates/database/db/src/collection/stream.rs CollectionDocStream::next_with_budget and ShortIdDocStream::next_with_budget; crates/database/db/src/txn/owner/actor.rs own";
const TESTS: &str = "crates/engine/query/src/plan/scan.rs a_scan_yields_even_when_it_rejects_every_row; crates/engine/query/src/plan/index_scan.rs index_scan_yields_across_successive_pulls; tools/integration-test/tests/testo/txn/cooperative.rs queued_requests_let_other_work_run_on_the_transaction_worker";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Cooperative query turns",
        name: "INV_BoundedPoll",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_CooperativeQueryTurns_{Green,Red_NoPause}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Cooperative query turns",
        name: "slice_preserves_line",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "CooperativeQueryTurns (lake build)",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
];
