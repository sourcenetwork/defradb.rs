mod query_arguments;
mod selection_aliases;
mod one_to_many {
    mod related_fields;
    mod related_types;
    mod simple;
    mod with_alias;
    mod with_count;
    mod with_count_filter;
    mod with_introspection;
    mod with_transform;
}
mod one_to_one {
    mod identical_schema;
    mod simple;
    mod with_restart;
    mod with_transform;
}
mod generation {
    mod activation;
    mod cleanup;
    mod follow_up;
    mod source_migration;
    mod truncate;
}
mod sync {
    mod eligibility;
    mod embedded_types;
    mod large_items;
    mod maintained;
    mod missing_history;
    mod pull;
    mod push;
    mod push_admission;
    mod refused_switch;
    mod role_in_a_set;
    mod switch;
    mod untrusted_history;
    mod untrusted_load;
    mod untrusted_update;
    mod view_only;
}
mod settings {
    mod dagless;
    mod directives;
    mod live_until_built;
    mod nesting;
    mod patches;
    mod storage;
}
mod simple {
    mod downsample_background;
    mod encrypted_skip;
    mod lens_scope;
    mod materialized;
    mod read_order;
    mod refresh_atomic;
    mod refresh_selectors;
    mod root_aggregates;
    mod simple;
    mod stored_query;
    mod streaming_cache;
    mod transform_cid_presence;
    mod transform_restart;
    mod view_rows;
    mod with_alias;
    mod with_contraints;
    mod with_default_value;
    mod with_embeddings;
    mod with_filter;
    mod with_introspection;
    mod with_multiple_sources;
    mod with_policy;
    mod with_transform;
    mod with_transform_aggregate;
    mod with_transform_cid;
    mod with_unique_index;
}
