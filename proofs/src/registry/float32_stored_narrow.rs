use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "document";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A Float32 value, a generated embedding included, is narrowed before it is
        // stored and before the document ID is computed.
        family: "Float32 stored narrow",
        name: "narrow_idem / load_after_store / id_survives_reload / same_narrow_same_id / list_same_narrow_same_id / raw_id_breaks_reload",
        axis: Lean,
        anchor: "crates/building-blocks/document/src/document.rs Document::set; crates/database/db/src/search/embedding.rs; crates/building-blocks/document/src/encoding.rs retype_float32",
        model_ref: "Float32Narrow (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/document/tests/integration/float32_tests.rs setting_a_float64_on_float32_stores_float32, setting_a_float64_array_on_float32_stores_float32, a_float32_array_encodes_five_bytes_per_element; tools/integration-test/tests/testo/collection_version/vector_embedding.rs a_generated_embedding_is_stored_as_float32",
    },
];
