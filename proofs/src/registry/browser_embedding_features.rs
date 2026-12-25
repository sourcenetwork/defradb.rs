use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "defra-wasm, inputs";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Browser embedding features",
        name: "Preserved / Lean / Supplied / FinalRefusal",
        axis: Tla,
        anchor: "crates/building-blocks/inputs/src/embeddings.rs call_embeddings, EmbeddingCallError::final_error; crates/surfaces/wasm/src/client.rs DefraClient::exec_request",
        model_ref: "MC_BrowserEmbeddingFeatures_{Green,Red_Default,Red_Lean,Red_Native,Red_Explicit,Red_Supplied,Red_Retry,Red_Probe}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/surfaces/wasm/tests/remote_embeddings.rs browser_generated_vectors_use_fetch, lean_browser_refuses_generated_vectors_but_keeps_supplied_ones; crates/building-blocks/inputs/src/embeddings.rs a_build_without_the_http_client_rejects_remote_embeddings",
    },
    Property {
        family: "Browser embedding features",
        name: "BrowserEmbeddingFeatures.default_requests / lean_never_requests / explicit_restores / native_preserved / supplied_bypasses",
        axis: Lean,
        anchor: "crates/building-blocks/inputs/src/embeddings.rs call_embeddings; crates/surfaces/wasm/src/client.rs DefraClient::exec_request",
        model_ref: "BrowserEmbeddingFeatures (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/wasm/tests/remote_embeddings.rs browser_generated_vectors_use_fetch, lean_browser_refuses_generated_vectors_but_keeps_supplied_ones",
    },
];
