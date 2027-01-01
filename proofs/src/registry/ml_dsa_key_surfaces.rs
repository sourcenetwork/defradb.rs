use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "crypto, db, cli, ffi, keyring";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ML-DSA key surfaces",
        name: "KeyFits, SyncFits, AsyncFits — the host can register and sign",
        axis: Tla,
        anchor: "crates/entry-points/ffi/src/remote_signer/register.rs::register_bytes crates/entry-points/ffi/src/remote_signer/mod.rs::sign_now crates/entry-points/ffi/src/remote_signer/pending.rs::defra_remote_sign_complete",
        model_ref: "MC_MlDsaRemoteBounds_{Green,Red_Key,Red_Sync,Red_Async}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/signature/ml_dsa_remote_signer.rs ml_dsa_remote_signers_accept_full_length_keys_and_signatures",
    },
    Property {
        family: "ML-DSA key surfaces",
        name: "The key type marker preserves the seed through storage and reuse",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/commands/identity.rs::IdentityNewArgs::execute crates/entry-points/cli/src/commands/stored_identity.rs::encode crates/foundation/keyring/src/signer.rs::get_key_bytes",
        model_ref: "MlDsaKeySurfaces.mlDsaMarkerRoundTrip / MlDsaKeySurfaces.mlDsaStoredLength",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/signature/ml_dsa_cli_key.rs printed_ml_dsa_keys_keep_their_did named_ml_dsa_keys_return_the_raw_seed",
    },
    Property {
        family: "ML-DSA key surfaces",
        name: "The remote signer limits fit ML-DSA-65 values",
        axis: Lean,
        anchor: "crates/entry-points/ffi/src/remote_signer/callback.rs::max_remote_signature_len crates/entry-points/ffi/src/remote_signer/register.rs::register_bytes",
        model_ref: "MlDsaKeySurfaces.mlDsaRemoteBounds / MlDsaKeySurfaces.mlDsaRemoteOversized",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/signature/ml_dsa_remote_signer.rs ml_dsa_remote_signers_accept_full_length_keys_and_signatures",
    },
    Property {
        family: "ML-DSA key surfaces",
        name: "The hybrid key marker preserves both seeds through storage and reuse",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/commands/identity.rs::IdentityNewArgs::execute crates/foundation/keyring/src/signer.rs::get_key_bytes",
        model_ref: "MlDsaKeySurfaces.ed25519MlDsaMarkerRoundTrip / MlDsaKeySurfaces.ed25519MlDsaStoredLength",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/signature/hybrid_cli_key.rs named_hybrid_keys_return_both_seeds, printed_hybrid_keys_keep_their_did, hybrid_jwk_exports_and_imports",
    },
    Property {
        family: "ML-DSA key surfaces",
        name: "The remote signer limits fit Ed25519 + ML-DSA-65 values",
        axis: Lean,
        anchor: "crates/entry-points/ffi/src/remote_signer/callback.rs::max_remote_signature_len crates/entry-points/ffi/src/remote_signer/register.rs::register_bytes",
        model_ref: "MlDsaKeySurfaces.ed25519MlDsaRemoteBounds / MlDsaKeySurfaces.ed25519MlDsaRemoteOversized",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/signature/hybrid_remote_signer.rs hybrid_remote_signers_accept_full_length_keys_and_signatures",
    },
    Property {
        family: "ML-DSA key surfaces",
        name: "NoBadSignatureEmitted — a produced signature verifies before emission",
        axis: Tla,
        anchor: "crates/foundation/crypto/src/keys/ml_dsa.rs MlDsa65PrivateKey::sign verified_signature_bytes; crates/database/db/src/block/builder/mod.rs verify_ml_dsa_signature compute_signature compute_signature_prepared",
        model_ref: "MC_MlDsaSignVerifyEmit_{Green,Red_NoVerify}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/block/builder_tests.rs remote_ml_dsa_signatures_are_verified_before_emission; crates/database/db/src/block/builder/mod.rs memoized_bad_ml_dsa_signature_is_refused_before_emission; crates/foundation/crypto/src/keys/ml_dsa.rs a_generated_signature_that_fails_verification_is_refused, deterministic_ml_dsa_signatures_verify_against_the_signer; tools/integration-test/tests/testo/signature/ml_dsa_bad_remote_signature.rs a_remote_ml_dsa_signature_over_other_bytes_refuses_the_create",
    },
];
