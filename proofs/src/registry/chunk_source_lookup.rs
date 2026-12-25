use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const ANCHOR: &str = "crates/engine/query/src/planner/builder/filter_prep.rs chunk_source_filter; crates/engine/query/src/plan/fk_lookup.rs scan; crates/engine/query/src/plan/type_join/join_side.rs JoinSide::target; crates/engine/query/src/planner/joins/filter_relation.rs apply_filter_relation_join; crates/engine/query/src/planner/joins/multi_level.rs join_filter_path_child";
const TESTS: &str = "tools/integration-test/tests/testo/chunk/source_filter.rs source_doc_id_filters_use_the_source_index_and_parent_fields_join; tools/integration-test/tests/testo/acp/dac/relation_filters.rs a_many_to_one_filter_matches_only_readable_related_documents, an_ordinary_relation_named_source_matches_only_readable_related_documents; crates/engine/query/src/planner/joins/relation_filter_execution_tests.rs a_foreign_key_is_exact_only_when_it_fills_the_index, indexed_side_filter_keeps_relation_when_parent_fk_is_indexed; crates/engine/query/src/planner/joins/relation_filter_execution_tests/warnings.rs unidirectional_filters_do_not_warn_about_missing_target_keys";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Chunk source lookup",
        name: "ChunkSourceLookup.Access / Shape / Key / Target",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "ChunkSourceLookup_*.cfg",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
    Property {
        family: "Chunk source lookup",
        name: "ChunkSourceLookup.same_rows / composite_prefix / simple_exact / target_key",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "ChunkSourceLookup (lake build)",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
];
