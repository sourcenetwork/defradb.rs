use keyring::{FileKeyring, Keyring};

use super::*;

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
