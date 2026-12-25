use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema, db, query, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A field embeds with the bundle of the nearest level naming any
        // setting: its own, else its collection's, else the node's. A model or
        // provider never comes from another level; a chosen level's missing
        // provider is the one its own model or URL infers (not on the field),
        // and its missing URL is a lower level's endpoint for the same
        // provider, else the provider's default. Only explicit values are
        // stored, and a write resolves the rest (RED: filling each setting on
        // its own sends the collection's OpenAI request to the node's Ollama
        // endpoint; the node's provider first sends Ollama's request to
        // OpenAI's endpoint).
        family: "Embedding defaults",
        name: "write_and_validation_agree / a_field_naming_a_setting_is_taken_whole / a_fields_url_stands / a_collections_bundle_is_taken_whole / the_nodes_bundle_answers_last / nothing_named_resolves_nothing / a_collections_signals_name_the_provider_before_the_nodes / a_fields_own_model_is_not_read / an_empty_field_takes_the_collections_bundle / runtime_named_provider_supplies_url / runtime_no_node_no_inference / stored_ignores_defaults / new_node_model_reaches_unset_fields / field_model_survives_default_changes / ofRust_never_some_empty / a_collections_openai_model_gets_openais_endpoint / the_collections_openai_endpoint_gets_openai / red_per_setting_sends_openai_to_the_nodes_ollama_url / red_the_nodes_provider_first_sends_ollama_to_openai / a_lower_url_fills_only_for_the_same_provider / another_providers_endpoint_hides_nothing / red_parking_at_another_providers_endpoint_sends_openai_to_ollama: a field takes the nearest level naming any setting as one bundle, never mixing a model or provider from another level, a chosen level infers its missing provider from its own model or URL (the field infers nothing) and takes a lower endpoint only for the same provider, skipping the levels below that name another provider's endpoint (RED: stopping at the collection's Ollama endpoint sends OpenAI's field to Ollama's server instead of the node's proxy), validation and a write resolve alike, nothing inherited is stored, and a write resolves a changed node default for every field whose field and collection name nothing",
        axis: Lean,
        anchor: "crates/foundation/schema/src/embedding.rs resolve_settings, EmbeddingSettings, infer_provider, default_url, VectorEmbeddingDescription::with_defaults, with_resolved_embeddings; crates/database/db/src/search/embedding.rs resolve_embedding_config_checked; crates/database/db/src/search/config.rs EmbeddingClientConfig::with_collection_defaults; crates/database/db/src/database/mod.rs DbOptions::embedding_config_for",
        model_ref: "EmbeddingDefaults (lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/schema/src/embedding.rs field_defaults_override_collection_defaults_that_override_node_defaults, the_nearest_layer_naming_a_setting_is_taken_whole, shared_defaults_supply_missing_field_settings, a_provider_supplies_its_default_url, an_incomplete_field_alone_keeps_go_missing_settings_errors, a_fields_own_model_and_url_infer_nothing, a_missing_url_takes_a_lower_endpoint_only_for_the_same_provider, a_missing_url_skips_a_lower_level_serving_another_provider; crates/engine/query/src/sdl_parse/parser_tests.rs a_field_naming_its_provider_takes_no_model_from_its_collection, node_defaults_do_not_change_the_stored_collection; crates/database/db/tests/search/embedding.rs resolve_embedding_config_takes_the_collections_bundle_over_the_nodes, a_field_naming_a_provider_takes_no_model_from_the_node, a_field_naming_only_a_url_takes_no_model_from_the_node; crates/database/db/tests/write/embedding_defaults.rs a_field_naming_only_a_model_takes_nothing_from_its_collection; tools/integration-test/tests/testo/embedding/defaults.rs a_collections_settings_take_no_model_from_the_node, a_field_overrides_its_collections_settings, a_field_naming_only_a_model_takes_nothing_from_its_collection, a_collections_model_and_url_name_its_provider_before_the_nodes, a_fields_own_model_infers_no_provider, a_field_naming_no_url_takes_its_same_provider_collections_endpoint, a_field_skips_its_collections_other_provider_endpoint_for_the_nodes_proxy",
    },
    Property {
        // A dense query over a vector field embeds its text with the bundle
        // the field's writes resolve to, so the query and the stored vectors
        // come from one provider and model; a query naming another provider
        // or model is refused, and a URL it names replaces only the endpoint.
        // A query over no embedding field keeps the request-then-node rule
        // (RED: the node-first rule queries a collection's OpenAI vectors
        // with Ollama). Not modeled: the completeness check
        // `field_query_input` runs first (`resolve_embedding_config_checked`);
        // `queryOver` accepts a bundle missing a URL, model or provider that
        // the code refuses, so these theorems hold over a superset of what it
        // sends.
        family: "Embedding defaults",
        name: "a_query_embeds_as_its_field_writes / a_query_naming_another_provider_is_refused / a_query_naming_another_model_is_refused / red_a_node_first_query_diverges_from_the_write: a dense query embeds with its vector field's provider and model and refuses any other",
        axis: Lean,
        anchor: "crates/database/db/src/search/embedding.rs field_query_input, QuerySettings; crates/database/db/src/search/dense.rs hybrid_search_dense, unbound_query_input; crates/entry-points/defra-node/src/dense_search.rs vector_field_embedding",
        model_ref: "EmbeddingDefaults (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/search/embedding.rs a_field_query_takes_the_collections_bundle_over_the_nodes_provider, a_field_query_skips_a_collection_endpoint_for_another_provider, a_field_query_with_no_settings_reports_the_url, a_query_without_a_url_takes_the_providers_endpoint, a_query_without_a_provider_or_url_infers_both_from_the_model, a_query_naming_nothing_known_still_needs_a_url; crates/database/db/tests/search/query_embedding.rs a_dense_query_embeds_with_its_vector_fields_settings; crates/entry-points/defra-node/src/benchmark_support_tests.rs dense_search_embeds_its_query_with_the_vector_fields_settings",
    },
    Property {
        // A chunk embedding switch never clears a provider, model or URL the
        // old embedding names, so what every node's write resolves for the
        // switched embedding is the value the switch stored. RED: a switch
        // clearing only the URL, or every setting, passes to each node's own
        // endpoint or bundle; one clearing only the provider or model leaves
        // it missing on every node.
        family: "Embedding defaults",
        name: "a_switch_keeps_a_named_provider / a_switch_keeps_a_named_model / a_switch_keeps_a_named_url / red_clearing_the_url_splits_nodes / red_clearing_every_setting_splits_nodes / clearing_only_the_provider_or_model_leaves_it_missing: an allowed chunk embedding switch keeps every setting the old embedding named, and each is resolved the same on every node",
        axis: Lean,
        anchor: "crates/foundation/schema/src/definition_validation/chunk_validators.rs chunk_embedding_switch_compatible, chunk_embedding_switch_settings; crates/foundation/schema/src/definition_validation/mod.rs validate_stored_embedding_changes",
        model_ref: "EmbeddingDefaults (lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/schema/tests/integration/chunk_validation_tests.rs a_stored_chunk_embedding_cannot_change_to_what_a_default_resolves, a_switch_cannot_clear_a_chunk_embeddings_settings; tools/integration-test/tests/testo/chunk/embed_switch_refused.rs a_switch_cannot_clear_a_setting_the_embedding_names, a_switch_cannot_clear_a_stored_embedding_setting",
    },
    Property {
        // A patch reports, per version, each embedding message that version
        // did not already carry; a version whose embedding settings the patch
        // writes carries nothing. One RED theorem per guard: ignoring the
        // written guard, pooling messages across versions, and dropping by
        // set each hide a message the patch introduced.
        family: "Embedding defaults",
        name: "a_written_version_reports_every_message / a_version_left_as_stored_reports_nothing_it_held / a_new_message_is_reported / a_message_never_cancels_across_versions / red_ignoring_written_hides_a_rewritten_message / red_pooling_lets_a_removed_version_excuse_another / red_dropping_by_set_hides_a_second_copy: a patch's embedding checks drop only messages the same unwritten version already carried, once each",
        axis: Lean,
        anchor: "crates/foundation/schema/src/definition_validation/mod.rs validate_patch_changes; crates/database/db/src/definition/patch/mod.rs",
        model_ref: "EmbeddingDefaults (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/write/embedding_defaults.rs a_patch_after_a_restart_without_the_defaults_is_not_refused; tools/integration-test/tests/testo/embedding/defaults.rs a_removed_collection_does_not_excuse_a_new_incomplete_embedding, a_patch_adding_a_field_its_collection_completes_is_accepted",
    },
];
