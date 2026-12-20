use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "document, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DateTime array restoration",
        name: "AcceptedInOrder / RejectedUnchanged / RenderPreserved / LiveRebuiltKeys — load restores valid time slots in order, keeps an invalid stored value unchanged, and renders and indexes valid times as a live write does",
        axis: Tla,
        anchor: "crates/building-blocks/document/src/document.rs Document::load; crates/building-blocks/document/src/encoding.rs retype_stored_value, normal_value_to_json; crates/database/db/src/definition/migration/reindex/page.rs ReindexPage::walk; crates/database/db/src/index/manager/value_extraction.rs expand_value_for_indexing",
        model_ref: "MC_DateTimeArrayRestoration_Green.cfg / MC_DateTimeArrayRestoration_Red_*.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/mutation/add/field_kinds/typed_nillable_arrays.rs an_unrelated_update_preserves_stored_datetime_arrays; crates/building-blocks/document/tests/integration/datetime_array_tests.rs a_stored_datetime_array_loads_as_times, a_stored_empty_json_array_loads_as_an_empty_time_array, a_stored_null_element_json_array_loads_as_nillable_times, a_retyped_time_array_renders_its_shortest_fraction; crates/database/db/tests/collection/validation.rs stored_datetime_arrays_require_every_non_null_element_to_parse; crates/database/db/tests/write/update.rs updating_an_unrelated_field_preserves_stored_datetime_arrays; crates/database/db/tests/read/index_string_timestamp.rs a_rebuilt_datetime_array_index_matches_the_live_one",
    },
    Property {
        family: "DateTime array restoration",
        name: "bad_slot_keeps_value / strict_render_and_key_identity / nullable_render_and_key_identity — no partial restoration, and successful restoration preserves the rendering and typed index components",
        axis: Lean,
        anchor: "crates/building-blocks/document/src/encoding.rs retype_stored_value, normal_value_to_json; crates/database/db/src/index/manager/value_extraction.rs expand_value_for_indexing",
        model_ref: "DateTimeArrayRestoration.bad_slot_keeps_value / DateTimeArrayRestoration.strict_render_and_key_identity / DateTimeArrayRestoration.nullable_render_and_key_identity",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/document/tests/integration/datetime_array_tests.rs a_stored_datetime_array_loads_as_times, a_stored_null_element_json_array_loads_as_nillable_times; crates/database/db/tests/collection/validation.rs stored_datetime_arrays_require_every_non_null_element_to_parse; crates/database/db/tests/read/index_string_timestamp.rs an_element_of_rfc3339_text_uses_the_datetime_array_index, a_rebuilt_datetime_array_index_matches_the_live_one",
    },
];
