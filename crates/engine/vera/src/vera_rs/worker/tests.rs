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
    assert_eq!(original.native(), upgraded.native());
    assert_eq!(worker.next_sequence(), 0);
    assert_eq!(worker.pending(), Some(wire.as_slice()));
    assert_eq!(worker.recover_wire(&wire).unwrap(), wire);
}
