use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "identity";

pub(super) const PROPERTIES: &[Property] = &[
Property {
    // The DID-binding half (a distinct identity cannot impersonate another)
    // IS observed behaviorally by the ACP test (ungranted bob denied). The
    // signer-binding half — forging a malformed / alg-confused token, or one
    // whose iss/signer DID mismatches its signature — is unreachable through
    // the public CLI (the client always signs correctly), so it is Boundary.
    family: "JWT issuer / algorithm binding",
    name: "INV_TokenBindsGenuineDid — alg/iss/sig bound to did(pubkey)",
    axis: Tla,
    anchor: "crates/building-blocks/identity/src/token/mod.rs::from_token",
    model_ref: "MC_Jwt_{Green,Red_NoAlgBinding,Red_NoIssBinding,Red_NoSig,Red_NoHybridEd,Red_NoHybridMlDsa}.cfg",
    tiers: &[Boundary],
    bound_by: "",
},
Property {
    family: "JWT issuer / algorithm binding",
    name: "INV_MlDsaAccepted — the genuine ML-DSA-65 token authenticates",
    axis: Tla,
    anchor: "crates/building-blocks/identity/src/token/mod.rs::from_token",
    model_ref: "MC_Jwt_Green.cfg",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/signature/ml_dsa.rs ml_dsa_bearer_authenticates_over_http",
},
Property {
    family: "JWT issuer / algorithm binding",
    name: "INV_HybridAccepted / INV_HybridBadEdRejected / INV_HybridBadMlDsaRejected — both hybrid halves authenticate and either invalid half is refused",
    axis: Tla,
    anchor: "crates/building-blocks/identity/src/token/mod.rs::from_token; crates/foundation/crypto/src/keys/hybrid.rs Ed25519MlDsa65PublicKey",
    model_ref: "MC_Jwt_{Green,Red_NoHybridEd,Red_NoHybridMlDsa}.cfg",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/signature/hybrid.rs hybrid_bearer_authenticates_over_http; crates/building-blocks/identity/tests/integration/token_tests.rs hybrid_roundtrip_requires_both_signature_halves",
},
];
