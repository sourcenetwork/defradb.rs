use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "kms, db, db-merge";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The unauthorized-denied leg is now observable: a serve-side
        // `tracing::warn!("DEK release DENIED")` at the KMS policy check makes the
        // previously-silent denial loggable, and the behavioral test reads node0's
        // log to confirm node0 denies the DEK to an unauthorized node1's fetch.
        // Secrecy of a released envelope remains a crypto Boundary (the X-Wing
        // envelope's unit tests in crates/foundation/crypto encryption::hybrid
        // and crates/database/kms key_envelope).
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
        anchor: "crates/building-blocks/inputs/src/service.rs Inner::inline, Inner::round_trip, Inner::answers; crates/database/kms/src/defra_kms.rs DefraKms::with_inputs, CHUNKS_IN_FLIGHT",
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
    Property {
        // Harvest-now-decrypt-later: a recorded reply must not open once
        // X25519 falls. G1 refuse classical requests, G2 advertise only the
        // X-Wing key, G3 refuse classical replies, G4 derive from both halves.
        family: "KMS key distribution",
        name: "INV_HarvestLearnsNoKeyOfThisLine / INV_UsesOnlyHybrid / INV_RefusalCarriesNoKey: a key of this line never sits under X25519 alone, a classical reply is never used, a refusal carries no key",
        axis: Tla,
        anchor: "crates/database/kms/src/key_envelope.rs seal_reply, open_reply; crates/database/kms/src/defra_kms.rs serve_request; crates/database/kms/src/remote.rs RemoteKeys::fetch_batch; crates/foundation/crypto/src/encryption/hybrid/schedule.rs Keys::derive",
        model_ref: "MC_KmsHybridEnvelope_{Green,Red_ServesClassical,Red_AdvertisesX25519,Red_AcceptsClassical,Red_X25519OnlyKeys}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/kms/src/defra_kms_tests.rs a_request_without_an_x_wing_key_is_refused_without_key_material, a_classical_reply_is_refused_and_nothing_is_stored, get_keys_identifies_the_requesting_node_on_the_wire; crates/foundation/crypto/src/encryption/hybrid/tests.rs one_component_secret_alone_opens_nothing",
    },
    Property {
        family: "KMS key distribution",
        name: "readKey_advertise / readCiphertext_frame / readSealed_seal / readKey_ok / readKey_classical / readKey_otherVersion: the hybrid envelope's framing reads back, and a classical or other-version value reads only as its refusal",
        axis: Lean,
        anchor: "crates/foundation/crypto/src/encryption/hybrid/key.rs XWingEncapsulationKey::advertise, from_advertised; crates/foundation/crypto/src/encryption/hybrid/schedule.rs EnvelopeOpener::decapsulate, EnvelopeOpener::open, EnvelopeSealer::seal_with_rng",
        model_ref: "KmsKeyEnvelope (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/crypto/src/encryption/hybrid/tests.rs advertised_keys_are_refused_by_reason, encapsulations_and_payloads_are_refused_by_version, the_vector_is_repeatable",
    },
];
