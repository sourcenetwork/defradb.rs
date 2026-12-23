use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Foreign-key index lookups",
        name: "composite_uses_prefix / single_keeps_exact / every_suffix_matches / other_parent_excluded / empty_prefix_scans_all",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/index_selection/types.rs IndexScanType::leading_value",
        model_ref: "ForeignKeyLookup.composite_uses_prefix / single_keeps_exact / every_suffix_matches / other_parent_excluded / empty_prefix_scans_all",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/planner/index_selection/foreign_key_tests.rs a_leading_lookup_keeps_the_bound_foreign_key; tools/integration-test/tests/testo/index/foreign_key_prefix.rs a_single_parent_uses_its_composite_fk_index, a_secondary_one_to_one_uses_its_composite_fk_index, an_exhaustive_join_keeps_only_real_orphans; tools/integration-test/tests/testo/chunk/relation_filter.rs a_chunk_listing_filters_on_an_indexed_parent_field",
    },
    Property {
        family: "Foreign-key index lookups",
        name: "INV_CompositePrefix / INV_SingleExact: all four lookup paths use the proper index key shape",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/index_selection/types.rs IndexScanType::leading_value; crates/engine/query/src/plan/type_join/type_join_one.rs TypeJoinOne::find_child_doc_by_fk_index, TypeJoinOne::next_inverted_index; crates/engine/query/src/plan/type_join/type_join_many/children.rs TypeJoinMany::build_child_cache_from_index; crates/engine/query/src/plan/orphan.rs OrphanNode::next",
        model_ref: "MC_ForeignKeyLookup_{Green,Red_Inverted,Red_One,Red_Many,Red_Orphan}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/engine/query/src/planner/index_selection/foreign_key_tests.rs a_leading_lookup_keeps_the_bound_foreign_key; tools/integration-test/tests/testo/index/foreign_key_prefix.rs a_single_parent_uses_its_composite_fk_index, a_secondary_one_to_one_uses_its_composite_fk_index, an_exhaustive_join_keeps_only_real_orphans; tools/integration-test/tests/testo/chunk/relation_filter.rs a_chunk_listing_filters_on_an_indexed_parent_field",
    },
];
