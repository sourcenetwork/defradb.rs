use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (plan, planner), integration-test";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The scan's page is counted in rows the read check let through, not in
        // candidates the scan emitted; the filter pulls only while the rows in
        // flight could still fill that page, so a short page is real; the
        // fallback skips what the routed phase produced; and the index holds
        // only the documents that have a vector, so the fallback really adds
        // rows. The `noPullRule` configuration is the pull rule removed; `noPageStop` is the scan that keeps pulling once the page is full.
        family: "Routed similarity page",
        name: "PageMatchesExhaustive / NoRowTwice / AcceptedIsReadable / PageRowsEmitted / NoNeedlessFallback / NoPullPastFullPage / EventuallyDone: a protected collection's routed similarity scan returns the exhaustive page, opens no fallback the index could have filled, pulls no candidate once the page is full, no row twice, drops no page row, and finishes",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/scan.rs ScanNode::next, ScanNode::open_vector_stream, ScanNode::open_vector_fallback_scan, ScanNode::page_is_short, ScanNode::routed_page_is_full; crates/engine/query/src/plan/permission_filter.rs PermissionFilterNode::next, PermissionFilterNode::may_pull, PermissionFilterNode::yield_allowed; crates/engine/query/src/planner/vector_routing.rs AcceptedRows",
        model_ref: "VectorRoutedPage_{Green,Green_Fallback,Green_Budget,Green_Widen}.cfg / VectorRoutedPage_Red_{CountEmitted,DeliverHidden,FinishEarly,NoDedup,NoPageStop,NoPullRule,NoWiden}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/similarity_routes.rs a_protected_page_is_the_readers_nearest_notes, a_revoked_grant_leaves_the_page_at_the_next_query; crates/engine/query/tests/integration/scan_vector_widening.rs a_full_page_stops_the_widened_batch_before_its_tail, a_lagging_check_does_not_widen_past_the_page, a_lagging_read_check_neither_duplicates_nor_drops_a_page_row, a_fallback_scan_keeps_checks_in_flight, an_exhausted_index_falls_back_to_the_collection; crates/entry-points/defra-node/tests/integration/vector_index_query_path.rs protected_similarity_pages_count_only_authorized_documents, documents_without_a_vector_still_fill_the_page",
    },
    Property {
        // The page law and the dedup law over lists: a prefix holding the page's
        // rows decides it, and the routed rows followed by the fallback rows
        // minus those repeat nothing and lose nothing.
        family: "Routed similarity page",
        name: "prefix_decides_page / stopping_rule / fallback_nodup / fallback_membership: an exact index's readable prefix holding offset + limit rows decides the page, and the fallback's dedup neither repeats nor drops a row",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/scan.rs ScanNode::page_is_short, ScanNode::wants_more_candidates, ScanNode::open_vector_fallback_scan; crates/engine/query/src/planner/vector_routing.rs AcceptedRows",
        model_ref: "RoutedPage.prefix_decides_page / stopping_rule / fallback_nodup / fallback_membership",
        tiers: &[Behavioral],
        bound_by: "crates/engine/query/tests/integration/scan_vector_widening.rs a_lagging_check_does_not_widen_past_the_page, a_lagging_read_check_neither_duplicates_nor_drops_a_page_row, a_fallback_scan_keeps_checks_in_flight, an_exhausted_index_falls_back_to_the_collection",
    },
];
