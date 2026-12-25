use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Embedding credential scope",
        name: "Only a nonempty matching trusted endpoint receives the node secret",
        axis: Lean,
        anchor: "crates/database/db/src/search/embedding.rs api_key_for_url",
        model_ref: "EmbeddingCredential.empty_denied / foreign_denied / matching_receives",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/chunk/embed_credentials.rs a_schema_endpoint_receives_no_node_key_on_create_or_update, the_node_endpoint_receives_its_key_on_create_and_update",
    },
    Property {
        family: "Embedding credential scope",
        name: "ScopedCredential: neither write path sends a secret to a foreign or empty endpoint",
        axis: Tla,
        anchor: "crates/database/db/src/search/embedding.rs api_key_for_url",
        model_ref: "MC_EmbeddingCredential_{Green,Red_Empty,Red_Foreign}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/chunk/embed_credentials.rs a_schema_endpoint_receives_no_node_key_on_create_or_update, the_node_endpoint_receives_its_key_on_create_and_update",
    },
];
