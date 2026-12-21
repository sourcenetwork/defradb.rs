use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "identity, defra-core, cli, pg-compat, defra-http";

const ANCHOR: &str = "crates/building-blocks/identity/src/token/mod.rs from_token_with_resolver, new_token_with_format; crates/building-blocks/identity/src/key_resolver.rs key_reference, ConfiguredKeys::resolve; crates/foundation/defra-core/src/signing/identity_store.rs find_configured_public_key";

const TESTS: &str = "tools/integration-test/tests/testo/signature/ml_dsa.rs ml_dsa_bearer_authenticates_over_http; crates/building-blocks/identity/tests/integration/token_tests.rs ml_dsa_key_reference_token_fits_proxy_headers_and_resolves, ml_dsa_legacy_full_key_token_still_authenticates, unknown_ml_dsa_key_reference_is_invalid_auth_token, configured_identity_resolves_ml_dsa_key_reference; crates/building-blocks/identity/tests/integration/key_reference_guards.rs";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Bearer key references",
        name: "INV_AcceptedKeyReference / INV_AcceptedLegacy: an accepted ML-DSA-65 key-reference token resolves a configured key whose type and reference bind the token and omits full-key claims; legacy tokens still bind subject and issuer",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_AuthKeyReference_{Green,Red_Unknown,Red_KeyType,Red_Binding,Red_Signature,Red_CompactClaims,Red_Version,Red_LegacyIssuer,Red_Algorithm}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Bearer key references",
        name: "ml_dsa_uses_compact_claims / compact_claim_bytes_do_not_depend_on_the_key / other_key_types_keep_full_key_claims / full_key_claim_bytes_keep_key_and_issuer / accepted_resolved_key_is_bound / unknown_reference_refused / configured_reference_resolves",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "AuthKeyReference (lake build)",
        tiers: &[Contract],
        bound_by: TESTS,
    },
];
