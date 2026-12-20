use keyring::{FileKeyring, Keyring};

use super::*;

fn permit(worker: &NativeWorker, attempt: AppAttemptId) -> ViewRegistrationPermit {
    ViewRegistrationPermit {
        attempt,
        journal: worker.journal_id(),
    }
}

#[test]
fn journal_identity_distinguishes_a_new_directory_using_the_same_signer() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let original = root.path().join("original");
    let fresh = root.path().join("fresh");
    let mut worker = NativeWorker::open(&original, &keyring, 9001).unwrap();
    let did = worker.did().to_owned();
    let journal = worker.journal_id();
    std::fs::create_dir(&fresh).unwrap();
    std::fs::copy(original.join("state.json"), fresh.join("state.json")).unwrap();
    let attempt = AppAttemptId::from_bytes([11; 16]);
    let permit = permit(&worker, attempt);
    let prepared = worker
        .prepare_bound(permit, Address::ZERO, Bytes::new())
        .unwrap();
    worker.validate_bound_send(&prepared).unwrap();
    drop(worker);
    let reopened = NativeWorker::open(&original, &keyring, 9001).unwrap();
    assert_eq!(reopened.journal_id(), journal);
    reopened.validate_bound_send(&prepared).unwrap();
    let mut replacement = NativeWorker::open(&fresh, &keyring, 9001).unwrap();
    assert_eq!(replacement.did(), did);
    assert_ne!(replacement.journal_id(), journal);
    assert!(replacement
        .prepare_bound(permit, Address::ZERO, Bytes::new())
        .is_err());
    assert!(replacement.validate_bound_send(&prepared).is_err());
    assert!(replacement.pending().is_none());
}

#[test]
fn an_old_backup_keeps_its_journal_identity_but_can_miss_an_attempt() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let original = root.path().join("original");
    let backup = root.path().join("backup");
    let mut worker = NativeWorker::open(&original, &keyring, 9001).unwrap();
    std::fs::create_dir(&backup).unwrap();
    for name in ["state.json", "application-journal-identity.json"] {
        std::fs::copy(original.join(name), backup.join(name)).unwrap();
    }
    let attempt = AppAttemptId::from_bytes([12; 16]);
    let prepared = worker
        .prepare_bound(permit(&worker, attempt), Address::ZERO, Bytes::new())
        .unwrap();
    drop(worker);
    let restored = NativeWorker::open(&backup, &keyring, 9001).unwrap();
    restored.require_journal(prepared.journal).unwrap();
    assert!(restored.bound_preparation(attempt).unwrap().is_none());
    assert!(restored.validate_bound_send(&prepared).is_err());
}

#[test]
fn reservation_recovers_before_an_identical_caller_can_use_the_slot() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let first = AppAttemptId::from_bytes([1; 16]);
    let twin = AppAttemptId::from_bytes([2; 16]);
    let target = Address::ZERO;
    let data = Bytes::from_static(b"same request");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    worker.reserve(first, target, data.clone()).unwrap();
    assert!(worker.pending().is_none());
    drop(worker);

    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    let original = worker.bound_preparation(first).unwrap().unwrap();
    assert_eq!(original.sequence, 0);
    assert!(worker.prepare(target, data.clone()).is_err());
    assert!(worker
        .prepare_bound(permit(&worker, twin), target, data.clone())
        .is_err());
    assert!(worker
        .prepare_bound(
            permit(&worker, first),
            target,
            Bytes::from_static(b"different request")
        )
        .is_err());
    assert!(worker
        .acknowledge_app_handoff(first, original.submission)
        .is_err());
    drop(worker);

    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert_eq!(
        worker
            .prepare_bound(permit(&worker, first), target, data)
            .unwrap(),
        original
    );
    assert!(worker.bound_preparation(twin).unwrap().is_none());
}

#[test]
fn an_unbound_pending_wire_cannot_be_retagged() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    let data = Bytes::from_static(b"same request");
    worker.prepare(Address::ZERO, data.clone()).unwrap();
    let id = AppAttemptId::from_bytes([3; 16]);
    assert!(worker
        .prepare_bound(permit(&worker, id), Address::ZERO, data)
        .is_err());
    assert!(worker.bound_preparation(id).unwrap().is_none());
}

#[test]
fn a_fresh_sdk_signer_cannot_adopt_an_old_reservation() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    worker
        .reserve(
            AppAttemptId::from_bytes([4; 16]),
            Address::ZERO,
            Bytes::new(),
        )
        .unwrap();
    drop(worker);
    std::fs::remove_file(directory.join("state.json")).unwrap();
    assert!(NativeWorker::open(&directory, &keyring, 9001).is_err());
}

#[test]
fn handoff_outlives_the_sdk_slot_and_replay_journal() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let id = AppAttemptId::from_bytes([5; 16]);
    let bearer = "private-bearer-token";
    let calldata = Bytes::from_static(b"delegate:private-bearer-token");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    let prepared = worker
        .prepare_bound(permit(&worker, id), Address::ZERO, calldata.clone())
        .unwrap();
    let confirmation = BoundConfirmation {
        submission: prepared.submission,
        revision: 7,
        success: false,
    };
    worker.bindings.confirm(id, confirmation).unwrap();
    assert!(worker
        .acknowledge_app_handoff(id, prepared.submission)
        .is_err());
    drop(worker);

    // Model the persisted SDK state just after ack, with no replay entry.
    let state = directory.join("state.json");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    json["next_sequence"] = serde_json::json!(1);
    json["pending"] = serde_json::Value::Null;
    std::fs::write(state, serde_json::to_vec(&json).unwrap()).unwrap();
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert!(!directory.join("application-preparation.json").exists());
    let path = directory.join(format!(
        "application-handoff-{}.json",
        hex::encode(id.as_bytes())
    ));
    let handoff = std::fs::read_to_string(path).unwrap();
    assert!(!handoff.contains(bearer));
    assert!(!handoff.contains(&hex::encode(bearer)));
    let stored: serde_json::Value = serde_json::from_str(&handoff).unwrap();
    assert!(stored["record"]["request_digest"].is_string());
    assert!(stored["record"].get("calldata").is_none());
    assert_eq!(
        worker
            .prepare_bound(permit(&worker, id), Address::ZERO, calldata.clone())
            .unwrap()
            .submission,
        prepared.submission
    );
    assert!(worker
        .prepare_bound(permit(&worker, id), Address::ZERO, Bytes::new())
        .is_err());
    assert!(worker
        .prepare_bound(permit(&worker, id), Address::repeat_byte(1), calldata)
        .is_err());
    assert_eq!(
        worker.bound_preparation(id).unwrap().unwrap().confirmation,
        Some(confirmation)
    );
    let next = AppAttemptId::from_bytes([7; 16]);
    let next_prepared = worker
        .prepare_bound(permit(&worker, next), Address::ZERO, Bytes::new())
        .unwrap();
    assert_eq!(next_prepared.sequence, 1);
    assert_ne!(next_prepared.submission, prepared.submission);
    // An unrelated record is not loaded by open or lookup of either live ID.
    std::fs::write(
        directory.join(format!("application-handoff-{}.json", hex::encode([8; 16]))),
        b"incomplete unrelated record",
    )
    .unwrap();
    assert!(worker.acknowledge_app_handoff(id, B256::ZERO).is_err());
    worker
        .acknowledge_app_handoff(id, prepared.submission)
        .unwrap();
    drop(worker);
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert!(worker.bound_preparation(id).unwrap().is_none());
    assert_eq!(worker.bound_preparation(next).unwrap(), Some(next_prepared));
    worker
        .acknowledge_app_handoff(id, prepared.submission)
        .unwrap();
}

#[test]
fn uncertain_reservation_write_disables_the_worker_until_reopen() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    worker.bindings.fail_after_replace = true;
    let id = AppAttemptId::from_bytes([6; 16]);
    assert!(worker
        .prepare_bound(permit(&worker, id), Address::ZERO, Bytes::new())
        .is_err());
    assert!(worker.bound_preparation(id).is_err());
    assert!(worker.prepare(Address::ZERO, Bytes::new()).is_err());
    drop(worker);
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert!(worker.bound_preparation(id).unwrap().is_some());
    assert!(worker.prepare(Address::ZERO, Bytes::new()).is_err());
    assert!(worker
        .prepare_bound(permit(&worker, id), Address::ZERO, Bytes::new())
        .is_ok());
}

#[test]
fn a_failed_reservation_rename_removes_only_its_staging_file() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    let unrelated = directory.join("unrelated.json.new");
    std::fs::write(&unrelated, b"leave this alone").unwrap();
    worker.bindings.fail_before_rename = true;
    let id = AppAttemptId::from_bytes([9; 16]);
    let payload = Bytes::from_static(b"bearer at reservation");
    let error = worker
        .prepare_bound(permit(&worker, id), Address::ZERO, payload)
        .unwrap_err();
    assert!(matches!(error, ProviderError::Unavailable(reason)
        if reason.contains("injected Vera reservation failure before rename")));
    assert!(!directory.join("application-preparation.json.new").exists());
    assert!(!directory.join("application-preparation.json").exists());
    assert!(unrelated.is_file());
    assert!(worker.ready().is_err());
    drop(worker);
    let worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert!(worker.bound_preparation(id).unwrap().is_none());
    assert_eq!(worker.next_sequence(), 0);
}

#[test]
fn worker_reopen_cleans_the_reservation_orphan_before_allowing_use() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    drop(NativeWorker::open(&directory, &keyring, 9001).unwrap());
    let orphan = directory.join("application-preparation.json.new");
    let unrelated = directory.join("unrelated.json.new");
    std::fs::write(&unrelated, b"leave this alone").unwrap();
    std::fs::create_dir(&orphan).unwrap();
    let Err(error) = NativeWorker::open(&directory, &keyring, 9001) else {
        panic!("a worker with an unremovable staging path must not open");
    };
    assert!(matches!(error, ProviderError::Unavailable(reason)
        if reason.contains("cannot remove Vera reservation staging file")
            && reason.contains("application-preparation.json.new")));
    std::fs::remove_dir(&orphan).unwrap();
    std::fs::write(&orphan, b"abandoned staged bearer bytes").unwrap();
    let worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert!(!orphan.exists());
    assert!(unrelated.is_file());
    assert_eq!(worker.next_sequence(), 0);
}

#[test]
fn pending_request_and_identity_survive_reopen() {
    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let directory = root.path().join("worker");
    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    let did = worker.did().to_owned();
    assert!(NativeWorker::open(&directory, &keyring, 9001).is_err());
    let payload = Bytes::from_static(b"request");
    let wire = worker
        .prepare(Address::ZERO, payload.clone())
        .unwrap()
        .to_vec();
    assert_eq!(
        worker.prepare(Address::ZERO, payload.clone()).unwrap(),
        wire
    );
    assert!(worker
        .prepare(Address::ZERO, Bytes::from_static(b"another"))
        .is_err());
    assert_eq!(worker.next_sequence(), 0);
    drop(worker);

    let mut worker = NativeWorker::open(&directory, &keyring, 9001).unwrap();
    assert_eq!(worker.did(), did);
    assert_eq!(worker.pending().unwrap(), wire);
    assert_eq!(worker.prepare(Address::ZERO, payload).unwrap(), wire);
    assert_eq!(keyring.list().unwrap().len(), 1);
    let other = NativeWorker::open(&root.path().join("other"), &keyring, 9001).unwrap();
    assert_ne!(other.did(), worker.did());
    assert_eq!(keyring.list().unwrap().len(), 2);
}

#[test]
fn configured_hybrid_signing_keeps_the_pending_command_and_sequence() {
    use vera_client::administration::CommandKeyRecord;
    use vera_crypto::mldsa65::SigningKey;
    use vera_domain::NativeRequest;

    let root = tempfile::tempdir().unwrap();
    let keyring = FileKeyring::open(root.path().join("keys"), b"password").unwrap();
    let mut worker = NativeWorker::open(&root.path().join("worker"), &keyring, 9001).unwrap();
    let payload = Bytes::from_static(b"journaled before enrollment");
    let pending = worker.prepare(Address::ZERO, payload).unwrap().to_vec();
    let original = NativeRequest::decode_wire(&pending).unwrap();
    let key = SigningKey::from_seed(&[3; 32]);
    let binding = CommandKeyRecord {
        public_key: key.public_key(),
        generation: 1,
        changed_at: 5,
    };

    worker
        .configure_hybrid_signing([4; 32], binding, key)
        .unwrap();
    let wire = worker.recover_wire(&pending).unwrap();
    let upgraded = NativeRequest::decode_wire(&wire).unwrap();
    assert!(matches!(upgraded, NativeRequest::Hybrid(_)));
    // The BLS half signs the hybrid message, which names the genesis: the
    // command and its sequence are kept, the signature is not.
    let (original, upgraded) = (original.native(), upgraded.native());
    assert_ne!(original.signature, upgraded.signature);
    let mut resigned = original.clone();
    resigned.signature = upgraded.signature;
    assert_eq!(&resigned, upgraded);
    assert_eq!(worker.next_sequence(), 0);
    assert_eq!(worker.pending(), Some(wire.as_slice()));
    assert_eq!(worker.recover_wire(&wire).unwrap(), wire);
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_hybrid_worker_signing")]
fn pending_rotation_keeps_the_signature_of_the_key_it_replaces() {
    let root = tempfile::tempdir().unwrap();
    let keyring = Arc::new(FileKeyring::open(root.path().join("keys"), b"password").unwrap());
    let mut worker =
        NativeWorker::open_with_keyring(&root.path().join("worker"), keyring, 9001).unwrap();
    let genesis = [4; 32];
    let first = SigningKey::from_seed(&[3; 32]);
    worker
        .configure_hybrid_signing(
            genesis,
            CommandKeyRecord {
                public_key: first.public_key(),
                generation: 1,
                changed_at: 5,
            },
            first,
        )
        .unwrap();
    let replacement = worker.stage_hybrid_signing(genesis, 1).unwrap();
    let calldata = vera_client::administration::encode_hybrid_command_key_rotation(&replacement);
    let original = worker
        .prepare(VERA_ADDRESS, calldata.into())
        .unwrap()
        .to_vec();

    // The node certified the new key before the worker learned its receipt.
    worker
        .activate_staged_key(
            genesis,
            CommandKeyRecord {
                public_key: replacement.public_key,
                generation: 2,
                changed_at: 6,
            },
        )
        .unwrap();
    assert_eq!(worker.recover_wire(&original).unwrap(), original);
    assert_eq!(worker.pending(), Some(original.as_slice()));
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_hybrid_worker_signing")]
fn a_worker_reopened_without_a_retained_keyring_activates_a_certified_rotation() {
    let root = tempfile::tempdir().unwrap();
    let keyring = Arc::new(FileKeyring::open(root.path().join("keys"), b"password").unwrap());
    let directory = root.path().join("worker");
    let genesis = [4; 32];
    let replacement = {
        let mut worker =
            NativeWorker::open_with_keyring(&directory, keyring.clone(), 9001).unwrap();
        let first = SigningKey::from_seed(&[3; 32]);
        worker
            .configure_hybrid_signing(
                genesis,
                CommandKeyRecord {
                    public_key: first.public_key(),
                    generation: 1,
                    changed_at: 5,
                },
                first,
            )
            .unwrap();
        worker.stage_hybrid_signing(genesis, 1).unwrap()
    };

    let mut reopened = NativeWorker::open(&directory, keyring.as_ref(), 9001).unwrap();
    assert_eq!(reopened.verify_staged_rotation(&replacement).unwrap(), 2);
    reopened
        .activate_staged_key(
            genesis,
            CommandKeyRecord {
                public_key: replacement.public_key,
                generation: 2,
                changed_at: 6,
            },
        )
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_hybrid_worker_signing")]
fn enrollment_reconciliation_requires_the_exact_first_generation_key() {
    let root = tempfile::tempdir().unwrap();
    let keyring = Arc::new(FileKeyring::open(root.path().join("keys"), b"password").unwrap());
    let directory = root.path().join("worker");
    let genesis = [4; 32];
    let mut worker = NativeWorker::open_with_keyring(&directory, keyring.clone(), 9001).unwrap();
    let unrelated = SigningKey::from_seed(&[3; 32]);
    let mut binding = CommandKeyRecord {
        public_key: unrelated.public_key(),
        generation: 1,
        changed_at: 5,
    };
    assert!(worker
        .verify_first_hybrid_binding(genesis, &binding)
        .is_err());
    let change = worker.stage_hybrid_signing(genesis, 0).unwrap();
    assert!(worker
        .verify_first_hybrid_binding(genesis, &binding)
        .is_err());
    binding.public_key = change.public_key;
    worker
        .verify_first_hybrid_binding(genesis, &binding)
        .unwrap();
    binding.generation = 2;
    assert!(worker
        .verify_first_hybrid_binding(genesis, &binding)
        .is_err());
    binding.generation = 1;
    drop(worker);
    let mut reopened = NativeWorker::open(&directory, keyring.as_ref(), 9001).unwrap();
    reopened
        .activate_staged_key(genesis, binding.clone())
        .unwrap();
    reopened
        .verify_first_hybrid_binding(genesis, &binding)
        .unwrap();
    assert!(reopened
        .verify_first_hybrid_binding([5; 32], &binding)
        .is_err());
}
