use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "identity, defra-http, pg-compat, defra-pinc, defra-p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "BLS bearer verifiers",
        name: "http_accepts / other_verifiers_refuse_bls",
        axis: Lean,
        anchor: "crates/building-blocks/identity/src/token/mod.rs refuse_verify_only_key; crates/surfaces/http/src/identity_extractor.rs extract_identity_from_auth_header; crates/database/pg-compat/src/handler/auth.rs DIDAuthHandler::on_startup; crates/database/pinc/src/transport.rs PincTransport::get_peer_identity; crates/surfaces/p2p-adapter/src/manage/auth.rs verify_actor_token",
        model_ref: "BlsBearer.http_accepts / BlsBearer.other_verifiers_refuse_bls",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/acp/dac/bls_identity.rs a_bls_identity_token_reads_its_own_document; crates/surfaces/http/tests/identity_extractor_tests.rs test_valid_bearer_token_extracts_did, test_secp256r1_bearer_token_extracts_did; tools/integration-test/tests/testo/signature/ml_dsa.rs ml_dsa_bearer_authenticates_over_http; crates/database/pg-compat/src/handler/auth.rs a_bls_password_is_invalid; crates/database/pinc/src/tests/peer_identity.rs a_bls_identity_token_is_a_transport_error; crates/surfaces/p2p-adapter/src/manage/auth.rs a_bls_actor_token_is_refused",
    },
    Property {
        family: "BLS bearer verifiers",
        name: "signing_keys_accepted",
        axis: Lean,
        anchor: "crates/building-blocks/identity/src/token/mod.rs refuse_verify_only_key",
        model_ref: "BlsBearer.signing_keys_accepted",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/identity/src/bls_mint_tests.rs bls12381_is_refused_outside_http",
    },
];
