use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "net, defra-http, cli";

const ANCHOR: &str = "crates/building-blocks/net/src/tls.rs provider, client_config_with; crates/building-blocks/net/src/grpc.rs Endpoint::connect; crates/surfaces/http/src/tls.rs TlsConfig::from_pem_file";
const TEST: &str = "tools/integration-test/tests/testo/node/https_key_exchange.rs https_negotiates_hybrid_and_accepts_classical_clients, pinc_wss_client_config_prefers_hybrid_key_exchange; crates/building-blocks/net/src/tls.rs provider_prefers_hybrid_key_exchange; crates/building-blocks/net/src/grpc.rs grpc_client_prefers_hybrid_key_exchange";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HTTPS key exchange",
        name: "HybridPreferred / ClassicalConnects / Tls12Connects",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_HttpsKeyExchange_{Green,Red_ClassicalFirst,Red_NoHybrid,Red_NoClassical,Red_NoTls12}.cfg",
        tiers: &[Behavioral],
        bound_by: TEST,
    },
    Property {
        family: "HTTPS key exchange",
        name: "hybrid_first / classical_fallback",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "HttpsKeyExchange.hybrid_first / HttpsKeyExchange.classical_fallback",
        tiers: &[Contract],
        bound_by: TEST,
    },
];
