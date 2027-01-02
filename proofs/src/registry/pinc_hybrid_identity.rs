use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc, integration-test";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Pinc hybrid peer identity",
        name: "roundtrip / accepted_kind_is_the_tag / legacy_length_is_not_a_hybrid_proof: exact-length local-link messages retain their payload and algorithm; a shortened hybrid proof cannot become a legacy proof",
        axis: Lean,
        anchor: "crates/database/pinc/src/local_link/proof.rs Message::parse, Message::body",
        model_ref: "PincLocalLinkIdentity.roundtrip / PincLocalLinkIdentity.accepted_kind_is_the_tag / PincLocalLinkIdentity.legacy_length_is_not_a_hybrid_proof",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/local_link/proof.rs hybrid_link_proofs_bind_the_key_and_both_signature_halves, legacy_link_messages_and_transcripts_keep_their_original_encoding",
    },
    Property {
        // A hybrid origin is accepted only when both signature halves verify,
        // its source key is present, and the key binds to the tagged node id.
        // A legacy Ed25519 origin with no key uses its untagged id; a carried
        // key must bind to that same id. The
        // hybrid seed, and so the peer id, is a function of the two stored
        // seeds; stealing the Ed25519 seed does not reveal ML-DSA-65.
        family: "Pinc hybrid peer identity",
        name: "INV_NoSingleHalfAuthentication / INV_NodeIdEncoding / INV_StableIdentity / INV_NoMlDsaFromStolenEdSeed / INV_DifferentMlDsaChangesIdentity: acceptance follows modeled key lengths, mismatch-first NodeId::matches and both signature halves; hybrid node ids are `04.` plus 64 hex chars; a legacy origin uses its Ed25519 key; two stored seeds name one hybrid identity; stealing Ed25519 does not yield ML-DSA-65; a different ML-DSA-65 seed changes the identity",
        axis: Tla,
        anchor: "crates/database/pinc/src/identity.rs PincIdentity::from_seeds, hybrid_seed, peer_id_from_seeds; crates/database/pinc/src/seed.rs PeerSeeds, load_or_generate_seeds; crates/database/pinc/src/serve.rs verify_signed_sender; crates/database/pinc/src/topics.rs authenticate_origin, verify_origin; crates/database/pinc/src/local_link/proof.rs Handshake::check",
        model_ref: "MC_PincHybridIdentity_{Green,Red_AllowBadTag,Red_AllowShort,Red_AllowUpper,Red_DerivedSeed,Red_DropPrefix,Red_LengthFirst,Red_NoEd,Red_NoKeyBinding,Red_NoKeyPresent,Red_NoLegacyBinding,Red_NoMlDsa,Red_ParseFirst,Red_RestartDrift,Red_SkipEdProof,Red_SkipHybridProof,Red_SkipKeyLength,Red_SkipPresence,Red_SkipSender,Red_SkipSigLength}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/identity.rs the_two_stored_seeds_keep_the_same_hybrid_seed_every_start, changing_only_the_ml_dsa_seed_changes_the_peer_id; crates/database/pinc/src/serve.rs a_hybrid_message_with_an_invalid_half_is_refused, a_hybrid_message_with_a_wrong_length_signature_is_refused_as_a_bad_signature; crates/database/pinc/src/topics.rs a_relayed_hybrid_origin_signature_with_an_invalid_half_is_refused, a_relayed_hybrid_origin_without_a_public_key_is_refused_as_missing_its_key, a_relayed_legacy_ed25519_origin_without_a_public_key_still_verifies; tools/integration-test/tests/testo/net/pinc_hybrid_identity.rs two_hybrid_identity_peers_replicate, a_hybrid_peer_with_one_invalid_signature_half_is_refused, a_restart_keeps_the_hybrid_peer_id",
    },
    Property {
        // The arithmetic side of the same contract: hybrid acceptance is the
        // conjunction of both checks, both halves and the key binding; legacy
        // acceptance needs the Ed25519 half and any carried key's binding;
        // the two stored seeds name one identity and the ML-DSA half stays
        // independent.
        family: "Pinc hybrid peer identity",
        name: "hybrid_node_id_encoding / legacy_node_id_encoding / mismatch_is_checked_before_length / invalid_ed25519_half_is_refused / invalid_ml_dsa_65_half_is_refused / missing_hybrid_public_key_is_refused / mismatched_hybrid_public_key_is_refused / mismatched_legacy_public_key_is_refused / legacy_origin_without_key_still_verifies / same_seeds_same_identity / different_ml_dsa_seed_different_identity / independent_ml_dsa_seed_is_kept",
        axis: Lean,
        anchor: "crates/database/pinc/src/identity.rs PincIdentity::from_seeds, hybrid_seed, peer_id_from_seeds; crates/database/pinc/src/seed.rs PeerSeeds, load_or_generate_seeds; crates/database/pinc/src/serve.rs verify_signed_sender; crates/database/pinc/src/local_link/proof.rs Handshake::check",
        model_ref: "PincHybridIdentity (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/identity.rs the_peer_id_is_the_tagged_hybrid_node_id, the_two_stored_seeds_keep_the_same_hybrid_seed_every_start, changing_only_the_ml_dsa_seed_changes_the_peer_id, the_public_peer_id_derivation_matches_the_transport_identity",
    },
];
