use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "vera";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // A worker's hybrid command key rotation is journaled signed by the key
    // it replaces. Recovery replays that wire as journaled, so a takeover
    // that voids the certification leaves a rotation Vera can take again;
    // and a worker opened again without a retained keyring loads the stored
    // rotation keys, so it holds the key of the generation the term names.
    family: "vera.rs hybrid rotation recovery",
    name: "INV_RotationSignedByReplacedKey / INV_NeverStuck: a replayed rotation is signed by the key it replaces, and a reopened worker holds the key of the generation its term certifies",
    axis: Tla,
    anchor: "crates/engine/vera/src/vera_rs/worker.rs NativeWorker::open, NativeWorker::stage_hybrid_signing, NativeWorker::activate_staged_key, NativeWorker::stored_rotation_key, NativeWorker::recover_wire",
    model_ref: "MC_HybridRotationRecovery_{Green,Red_ResignsRotation,Red_ForgetsRotationKeys}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/engine/vera/src/vera_rs/worker/tests.rs pending_rotation_keeps_the_signature_of_the_key_it_replaces, a_worker_reopened_without_a_retained_keyring_activates_a_certified_rotation",
}];
