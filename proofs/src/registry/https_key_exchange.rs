use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "net, defra-http, cli";

const ANCHOR: &str = "crates/building-blocks/net/Cargo.toml prefer-post-quantum; crates/building-blocks/net/src/tls.rs provider, server_config_from_pem, client_config_with; crates/building-blocks/net/src/grpc.rs Endpoint::connect; crates/surfaces/http/src/tls.rs TlsConfig::from_pem_file";
const TEST: &str = "tools/integration-test/tests/testo/node/https_key_exchange.rs https_negotiates_hybrid_and_accepts_classical_clients, pinc_wss_client_config_prefers_hybrid_key_exchange; crates/building-blocks/net/src/tls.rs provider_prefers_hybrid_key_exchange; crates/building-blocks/net/src/grpc.rs grpc_client_prefers_hybrid_key_exchange";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HTTPS key exchange",
        name: "hybrid_first / classical_fallback / tls12_fallback / hybrid_offer_never_downgrades",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "HttpsKeyExchange.hybrid_first / HttpsKeyExchange.classical_fallback / HttpsKeyExchange.tls12_fallback / HttpsKeyExchange.hybrid_offer_never_downgrades",
        tiers: &[Behavioral, Boundary],
        bound_by: TEST,
    },
];
