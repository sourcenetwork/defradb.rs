use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #4059: a join read the children whose FK equals a parent's doc ID.
        // On a composite FK index that entry is keyed by more than the FK, so an
        // exact match looked for the doc short ID inside the second field, and
        // the join found no child at all. A prefix scan reads every entry that
        // starts with the FK.
        family: "Composite foreign-key index lookup",
        name: "CompositeIndexLookup.prefix_read_finds_every_doc_under / prefix_read_keeps_only_that_value / exact_read_agrees_with_prefix_read_on_one_field / exact_read_misses_a_composite_entry / equality_read_finds_every_matching_doc: a prefix scan on a value returns exactly the documents whose entry starts with that value, an exact match agrees with it on a one-field index, an exact match on a value alone returns nothing when every entry is keyed by two values, and the read the planner picks for an equality on the first indexed field finds every matching document, whether the index has one field or many",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/index_selection/types.rs IndexScanType::equality; crates/engine/storage/src/index/eq_iterator.rs ExactMatchIterator::extract_doc_short_id; crates/engine/query/src/planner/joins/join_one.rs; crates/engine/query/src/planner/joins/join_many.rs; crates/engine/query/src/plan/type_join/type_join_one.rs",
        model_ref: "CompositeIndexLookup (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/relation_filter_composite_fk.rs one_parent_finds_its_children_through_a_composite_fk_index, several_parents_find_their_children_through_a_composite_fk_index, a_relation_filter_finds_its_parent_through_a_composite_fk_index, a_child_holding_the_fk_is_found_through_a_composite_fk_index",
    },
];
