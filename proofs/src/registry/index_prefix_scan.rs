use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A read that names only a composite index's leading fields is a
        // prefix scan over their bytes, so it finds every entry whose leading
        // fields match; a read naming every field finds the entries whose
        // fields are exactly those values (one for a unique index, one per
        // document sharing them for a non-unique one). The property is not
        // temporal: it relates one read to the entries its key pattern covers,
        // so it is proved in Lean and needs no TLA+ model.
        family: "Index prefix scan",
        name: "IndexPrefixScan.partial_read_finds_every_match / full_read_is_the_exact_entry / every_document_of_the_values_is_one_entry / dispatch_splits / negative_sep_head_collides / sentinel_breaks_prefix_free / bytes_code_prefix_free / marker_fixed_code_prefix_free: a read naming a composite index's leading fields finds exactly the entries whose leading fields match and no other entry, a read naming every field finds only the entries whose fields are those values, documents sharing those values are separate keys whose equal keys name the same document (one entry per document sharing them), the dispatch takes the prefix branch exactly when the value list is shorter than the index's fields and the exact branch exactly when it names them all, a raw encoder whose value encoding starts with the separator byte would match an entry with no fields at all, and a code that admitted PathMax as a value would not be prefix-free at all (the matching theorems are conditional on Code.prefix_free over the stored-value domain; bool, null, the terminated bytes body both directions and a marker over a fixed-width payload are proved in OrderEncoding.PrefixFree)",
        axis: Lean,
        anchor: "crates/database/db/src/index/manager/read.rs IndexRead::get_matching, IndexRead::scan_prefix, IndexRead::get; crates/engine/storage/src/index/range_iterator.rs RangeIterator::new_prefix; crates/engine/storage/src/index/eq_iterator.rs ExactMatchIterator::new_simple; crates/engine/storage/src/keys/datastore/index_key.rs IndexDataStoreKey::try_bytes; crates/engine/storage/src/field_value.rs encode_field_value",
        model_ref: "IndexPrefixScan (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/index/query_with_composite_index_partial_match.rs join_through_a_foreign_key_that_leads_a_composite_index_returns_every_child, filter_through_a_relation_whose_foreign_key_leads_a_composite_index_returns_every_match, count_of_children_read_through_a_foreign_key_that_leads_a_composite_index, filter_on_the_leading_field_of_a_composite_index_returns_every_match, full_key_match_on_a_non_unique_composite_index_returns_every_document_with_those_values",
    },
];
