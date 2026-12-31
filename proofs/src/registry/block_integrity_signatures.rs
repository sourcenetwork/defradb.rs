use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-merge, defra-core, blockstore, crypto";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Block integrity / signatures",
        name: "INV_Whole / INV_Longest / INV_Suffix — a rejected public key shows the longest whole prefix in the byte budget and reports the original length only when truncated",
        axis: Tla,
        anchor: "crates/foundation/crypto/src/keys/generation.rs public_key_from_string",
        model_ref: "MC_PublicKeyPreview_{Green,Red_Split,Red_Short,Red_Gate,Red_Length}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/signature/public_key.rs invalid_hex_reports_a_whole_character_prefix",
    },
    Property {
        family: "Block integrity / signatures",
        name: "PublicKeyPreview.whole_and_longest — the greatest character boundary within the limit is a safe and maximal cut",
        axis: Lean,
        anchor: "crates/foundation/crypto/src/keys/generation.rs public_key_from_string",
        model_ref: "PublicKeyPreview (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/crypto/tests/integration/keys_tests.rs public_key_preview_respects_the_byte_budget",
    },
    Property {
        family: "Block integrity / signatures",
        name: "Ed25519KeyAdmission.small_order_refused / accept_needs_admission — bytes are taken as an Ed25519 public key only when they name a point that is not of small order, and no signature is accepted for a refused key",
        axis: Lean,
        anchor: "crates/foundation/crypto/src/keys/ed25519.rs Ed25519PublicKey::from_bytes, Ed25519PublicKey::verify",
        model_ref: "Ed25519KeyAdmission (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/signature/public_key.rs small_order_ed25519_public_keys_are_refused; crates/foundation/crypto/src/keys/ed25519.rs a_signature_against_a_small_order_key_is_refused",
    },
    Property {
        // Verify-before-merge fires only on the P2P merge path; injecting a
        // forged/unsigned block needs an adversarial peer, not reachable through
        // the public CLI. Rust makes signature verification mandatory (model->code
        // audit) and EUF-CMA is a named crypto boundary, so this is structural.
        family: "Block integrity / signatures",
        name: "INV_OnlyVerifiedMerged — verify-before-merge, author bound to verified DID",
        axis: Tla,
        anchor: "crates/database/db (merge) sig verify; crates/foundation/defra-core/src/batch_signing.rs",
        model_ref: "MC_Integrity_{Green,HonestConvergence,Red_NoCheck,Red_ReplayNoCheck,Red_SigOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
