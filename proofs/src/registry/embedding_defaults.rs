use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A field's embedding settings are stronger than the collection's,
        // which are stronger than the node's. Only a level that set no value
        // passes the choice to the next level, and the stored effective values
        // are stable when resolved again.
        family: "Embedding defaults",
        name: "field_wins / collection_fills / node_fills / nothing_stays_unset / resolve_idempotent / provider and URL inference: field settings win over collection and node defaults, each lower level fills only an unset value, an effective description resolves to itself, and recognized provider or model signals supply an omitted provider and URL",
        axis: Lean,
        anchor: "crates/foundation/schema/src/embedding.rs VectorEmbeddingDefaults::with_missing_from, infer_provider, default_url, VectorEmbeddingDescription::with_defaults",
        model_ref: "EmbeddingDefaults (lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/schema/src/embedding.rs field_defaults_override_collection_defaults_that_override_node_defaults, shared_defaults_supply_missing_field_settings, an_incomplete_field_alone_keeps_go_missing_settings_errors; crates/engine/query/src/sdl_parse/parser_tests.rs embedding_field_provider_overrides_shared_model_before_url_inference",
    },
];
