use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "kms, db, db-merge, p2p, crypto";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Harvest-now-decrypt-later: a recorded reply must not open once
        // X25519 falls. G1 refuse classical and version 1 requests, G2
        // advertise only the X-Wing key, G3 refuse replies that are not
        // version 2 X-Wing, G4 derive from both halves.
        family: "KMS key distribution",
        name: "INV_HarvestLearnsNoKeyOfThisLine / INV_UsesOnlyHybrid / INV_RefusalCarriesNoKey / INV_AcceptedContextBound / INV_AcceptedBlockVersion / INV_AcceptedCurrentRound: a key of this line never sits under X25519 alone, a classical, stale or misattributed reply is never used, and a refusal carries no key",
        axis: Tla,
        anchor: "crates/foundation/crypto/src/encryption/hybrid_ecies.rs Recipient::parse, RequestKey::decapsulate, ReplyOpener::open, derive_keys; crates/database/kms/src/ecies_envelope.rs request_refusal; crates/database/kms/src/defra_kms.rs serve_request; crates/database/kms/src/remote.rs RemoteKeys::fetch_batch; crates/database/p2p/src/kms/pubsub_transport.rs dispatch_incoming",
        model_ref: "MC_HybridKmsEnvelope_{Green,Red_AcceptsClassical,Red_AdvertisesX25519,Red_DropContext,Red_LegacyTopicServes,Red_OpenVersion,Red_RefusalCarriesKey,Red_ReplayOldReply,Red_ServesClassical,Red_SkipBareRefusal,Red_SkipBlockSize,Red_SkipEncSize,Red_SkipEncValidation,Red_SkipEncVersion,Red_SkipKeySize,Red_SkipKeyValidation,Red_SkipKeyVersion,Red_X25519OnlyKeys}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/kms/src/defra_kms_tests.rs serve_request_returns_block_bytes_sealed_under_x_wing, get_keys_identifies_the_requesting_node_on_the_wire; crates/database/kms/src/defra_kms_envelope_tests.rs a_version_1_reply_or_block_is_refused_and_nothing_is_stored, a_tampered_or_misattributed_reply_stores_nothing; crates/database/p2p/src/kms/pubsub_transport.rs legacy_request_gets_only_a_correlated_refusal; crates/foundation/crypto/src/encryption/hybrid_ecies_tests.rs knowing_the_x25519_secret_without_the_ml_kem_secret_opens_nothing, a_changed_block_aad_context_or_encapsulation_does_not_open",
    },
    Property {
        family: "KMS key distribution",
        name: "readKey_frame / readCiphertext_frame / readSealed_seal / readKey_ok / readKey_versionOne / requestRefusal_classical / requestRefusal_invalid / requestRefusal_sealTo_valid / readSealed_otherVersion / readSealed_short / openReply_otherVersion / openReply_short / info_injective / derive_keys_context_separation / derive_keys_recipient_separation / derive_keys_encapsulation_separation: the X-Wing envelope's framing reads back, the opener checks version before length, and the HKDF info separates the responder context",
        axis: Lean,
        anchor: "crates/foundation/crypto/src/encryption/hybrid_ecies.rs versioned, Recipient::parse, RequestKey::decapsulate, ReplyOpener::open, derive_keys; crates/database/kms/src/ecies_envelope.rs request_refusal",
        model_ref: "HybridKmsEnvelope (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/crypto/src/encryption/hybrid_ecies_tests.rs values_of_version_1_or_another_shape_are_refused, a_block_shorter_than_seal_writes_is_too_short, the_vector_is_repeatable; crates/database/kms/src/ecies_envelope.rs a_classical_key_needs_the_hybrid_key_and_another_version_is_unsupported",
    },
    Property {
        // The unauthorized-denied leg is now observable: a serve-side
        // `tracing::warn!("DEK release DENIED")` at the KMS policy check makes the
        // previously-silent denial loggable, and the behavioral test reads node0's
        // log to confirm node0 denies the DEK to an unauthorized node1's fetch.
        // Secrecy of a released envelope remains a crypto Boundary (proven by
        // the X-Wing envelope unit tests in crypto's hybrid_ecies).
        family: "KMS key distribution",
        name: "INV_AuthorizedEventuallyGets / no-unauthorized-usable",
        axis: Tla,
        anchor: "crates/database/kms/src/defra_kms.rs serve_request; crates/database/kms/src/nac_dac_policy.rs",
        model_ref: "MC_Kms_{Green,BroadcastCiphertext_Red,NoPolicy_Red,Replay_Red,RevokeReplay_Green,Revoke_Red}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/encryption/peer_node_identity_grant.rs an_ungranted_peer_receives_the_blocks_but_not_the_key",
    },
    Property {
        family: "KMS key distribution",
        name: "chunks_flatten / chunk_size_le / answers_in_order / answers_length: a key batch split for a transport asks for every key once, no chunk over the per-request limit, and answers every key in its place",
        axis: Lean,
        anchor: "crates/database/kms/src/defra_kms.rs DefraKms::with_inputs, CHUNKS_IN_FLIGHT; crates/building-blocks/inputs/src/service.rs Inner::inline, Inner::answers",
        model_ref: "KmsChunks (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/kms/src/remote_tests.rs a_batch_is_split_to_the_keys_a_transport_carries, a_split_batch_keeps_few_chunks_on_the_wire_at_once, a_retryable_send_failure_of_one_chunk_is_retried",
    },
    Property {
        family: "KMS key distribution",
        name: "WindowBound / PermitBound / RetriedBeforeError / OwnOutcome / AllAnswered: an inline call's chunks run at most flights_per_group at once and max_in_flight on the wire, a chunk errs only after its retries, each chunk's keys get that chunk's own outcome, and every chunk is answered",
        axis: Tla,
        anchor: "crates/building-blocks/inputs/src/service.rs Inner::inline, Inner::round_trip, Inner::answers; crates/building-blocks/inputs/src/service_core.rs ServiceCore::run_inline_batches, ServiceCore::run_round_trip; crates/database/kms/src/defra_kms.rs DefraKms::with_inputs, CHUNKS_IN_FLIGHT",
        model_ref: "MC_InlineBatchFlights_{Green,Red_Permit,Red_Retry,Red_Shared,Red_Window}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/kms/src/remote_tests.rs a_split_batch_keeps_few_chunks_on_the_wire_at_once, a_retryable_send_failure_of_one_chunk_is_retried",
    },
    Property {
        // A merge that needs a DEK fetches it inline on the serial merge
        // executor, blocking unrelated merges for up to RESPONSE_TIMEOUT (5 s,
        // plus up to SUBSCRIBER_WAIT_TIMEOUT, 10 s, when no subscriber is
        // known). KeyUnavailable is retryable, so an unauthorized replica pays
        // this on every re-drive.
        family: "KMS key distribution",
        name: "LIVE_UnrelatedMergeProgress is not claimed: a merge awaiting a DEK holds the merge executor",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/dispatch.rs merge_with_retries; crates/database/p2p/src/kms/pubsub_transport.rs RESPONSE_TIMEOUT, SUBSCRIBER_WAIT_TIMEOUT",
        model_ref: "MC_EncryptedLwwReplay_Green.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A write asks the KMS once per key scope: every field under document
        // encryption shares the document key, and a field key is never it.
        // Exercised by the testo scenarios
        // encryption::field_commit::*_should_use_dedicated_enc_key_for_individual_fields.
        family: "KMS key distribution",
        name: "DocKeyScopes.same_scope_same_key / different_scope_different_key",
        axis: Lean,
        anchor: "crates/database/db/src/write/prepare.rs KMS key preparation (`generated` memo)",
        model_ref: "DocKeyScopes (lake build)",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/encryption/field_commit.rs doc_encryption_field_with_doc_and_field_encryption_should_use_dedicated_enc_key_for_individual_fields",
    },
];
