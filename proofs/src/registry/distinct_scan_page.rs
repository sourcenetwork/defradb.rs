use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db";
const PLAN: &str = "crates/database/db/src/read/index_order.rs collect_with_limit; crates/database/db/src/read/doc/index_scan.rs DbDocFetcher::get_by_index_scan_with_budget; crates/database/db/src/read/lensed/autocommit/scan.rs LensedAutoCommitFetcher::get_by_index_scan_inner; crates/database/db/src/read/lensed/fetcher/scan.rs LensedDocFetcher::get_by_index_scan_inner";
const CASE: &str = "crates/database/db/tests/read/index_scan_budget.rs every_fetcher_pages_distinct_documents_not_array_entries";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Distinct documents in bounded index scans",
        name: "Distinct documents in bounded index scans",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "DistinctScanPage.duplicate / rejected / next",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Distinct documents in bounded index scans",
        name: "INV_Page",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_DistinctScanPage_{Green,Red_Physical,Red_Again,Red_Early,Red_Offset,Red_Stats}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
