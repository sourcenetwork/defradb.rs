//! Encrypting a backup file and sealing its trailer
//! (`defra.backup.car.encrypt`, `defra.backup.car.seal`): the round trips, the
//! refusals before a byte is read or written, and the seal's check.

use std::sync::Arc;

use age::secrecy::{ExposeSecret as _, SecretString};
use crypto::keys::PrivateKey as _;
use db::backup::{Cipher, Identities};
use db::DbOptions;
use identity::{Identity as _, RawIdentity};

use super::backup_export::{add_user, export, users};

/// An identity file's text holding `keys`, as `age-keygen` writes it.
fn identity_file(keys: &[&age::x25519::Identity]) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keys.txt");
    let text: String = keys
        .iter()
        .map(|key| {
            format!(
                "# {}\n{}\n",
                key.to_public(),
                key.to_string().expose_secret()
            )
        })
        .collect();
    std::fs::write(&path, text).unwrap();
    (directory, path)
}

/// A passphrase file's path, holding `passphrase`.
fn passphrase_file(passphrase: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("passphrase.txt");
    std::fs::write(&path, format!("{passphrase}\n")).unwrap();
    (directory, path)
}

/// A fresh X25519 identity: the recipient format a backup encrypts to
/// (`defra.backup.car.encrypt.recipients`).
#[allow(
    deprecated,
    reason = "a backup's recipients are classic X25519; the post-quantum default is not the format under test"
)]
fn key() -> age::x25519::Identity {
    age::x25519::Identity::generate()
}

/// The identities the file at `path` holds.
fn identities(path: &std::path::Path) -> Identities {
    Identities::load(Some(path), None).unwrap().unwrap()
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
#[mantra_macros::req_test("defra.backup.car.encrypt.recipients")]
fn an_encrypted_file_decrypts_to_the_plaintext_backup() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        let plaintext = export(&database, false).await.unwrap();

        let recipient = key();
        let cipher = Cipher::parse(&[recipient.to_public().to_string()], None)
            .unwrap()
            .unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, plaintext.clone())
            .await
            .unwrap();
        assert!(db::backup::is_encrypted(&encrypted), "an age file");
        assert!(!db::backup::is_encrypted(&plaintext));

        let (_kept, path) = identity_file(&[&recipient]);
        assert_eq!(
            db::backup::decrypt_all(&identities(&path), &encrypted).unwrap(),
            plaintext,
            "the plaintext is the unchanged backup"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn a_passphrase_encrypts_and_opens_a_file() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        let plaintext = export(&database, false).await.unwrap();

        let (_kept, path) = passphrase_file("correct horse battery staple");
        let passphrase = db::backup::passphrase(Some(&path)).unwrap();
        assert_eq!(
            passphrase.as_ref().unwrap().expose_secret(),
            "correct horse battery staple",
            "the last newline is not part of it"
        );
        let cipher = Cipher::parse(&[], passphrase.clone()).unwrap().unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, plaintext.clone())
            .await
            .unwrap();
        let right = Identities::load(None, passphrase).unwrap().unwrap();
        assert_eq!(
            db::backup::decrypt_all(&right, &encrypted).unwrap(),
            plaintext
        );

        let (_other_kept, other) = passphrase_file("wrong");
        let wrong = Identities::load(None, db::backup::passphrase(Some(&other)).unwrap())
            .unwrap()
            .unwrap();
        let error = db::backup::decrypt_all(&wrong, &encrypted).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the passphrase does not decrypt the backup"
        );
    })
    .unwrap();
}

/// A passphrase encryption of `CHUNKS` age chunks' worth of bytes, the offset
/// its header ends at, and the offset its first ciphertext chunk begins at
/// (after the 16-byte payload nonce). Any plaintext will do: the cuts and the
/// header are age's, before a byte of backup is parsed.
async fn chunked(passphrase: &str) -> (Vec<u8>, usize, usize) {
    const CHUNKS: usize = 4;
    const NONCE: usize = 16;
    let plaintext: Vec<u8> = (0..CHUNKS * (64 << 10))
        .map(|byte| (byte % 251) as u8)
        .collect();
    let (_kept, path) = passphrase_file(passphrase);
    let passphrase = db::backup::passphrase(Some(&path)).unwrap();
    let cipher = Cipher::parse(&[], passphrase).unwrap().unwrap();
    let encrypted = db::backup::encrypt_all(None, &cipher, plaintext)
        .await
        .unwrap();
    // The header is its magic, stanzas and MAC line: the payload, its nonce
    // first, starts after that line's newline.
    let mac = encrypted
        .windows(5)
        .position(|bytes| bytes == b"\n--- ")
        .expect("the age header has a MAC line");
    let mac_line = mac + 1;
    let header = mac_line
        + encrypted[mac_line..]
            .iter()
            .position(|byte| *byte == b'\n')
            .expect("the MAC line ends with a newline")
        + 1;
    (encrypted, header, header + NONCE)
}

/// `encrypted` cut to `keep` bytes, its length probed with the passphrase
/// `passphrase`: what the HTTP client does before it sends an import.
fn probe_failure(encrypted: &[u8], keep: usize, passphrase: &str) -> String {
    let (_kept, path) = passphrase_file(passphrase);
    let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
        .unwrap()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("cut.car");
    write_file(&file, &encrypted[..keep]);
    workers::block_on(async {
        db::backup::decrypt(None, file, right)
            .length()
            .await
            .unwrap_err()
            .to_string()
    })
    .unwrap()
}

/// `encrypted` cut to `keep` bytes, read with the passphrase `passphrase`.
fn cut_failure(encrypted: &[u8], keep: usize, passphrase: &str) -> String {
    let (_kept, path) = passphrase_file(passphrase);
    let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
        .unwrap()
        .unwrap();
    db::backup::decrypt_all(&right, &encrypted[..keep])
        .unwrap_err()
        .to_string()
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_file_cut_anywhere_in_its_plaintext_is_truncated() {
    workers::block_on(async {
        let (encrypted, header, _first) = chunked("correct horse battery staple").await;
        assert!(encrypted.len() > 3 * ((64 << 10) + 16), "several chunks");
        // Inside the header, just past it, in the middle of the plaintext's
        // chunks, and one byte from the end: every cut is the cut text, not
        // age's own "decryption error".
        let mut cuts = vec![header - 1, header, header + 1, encrypted.len() / 2];
        cuts.extend((1..=3).map(|back| encrypted.len() - back));
        for keep in cuts {
            assert_eq!(
                cut_failure(&encrypted, keep, "correct horse battery staple"),
                "the encrypted backup is truncated",
                "cut to {keep} of {} bytes",
                encrypted.len()
            );
        }

        // The whole file opens: the cuts are what is refused, not the file.
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        assert!(db::backup::decrypt_all(&right, &encrypted).is_ok());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_file_whose_header_does_not_parse_is_corrupt() {
    workers::block_on(async {
        let (mut encrypted, header, _first) = chunked("correct horse battery staple").await;
        // A byte of the header's MAC line flipped: the header parses and its
        // MAC does not check, which is the header's corruption, not the key's.
        let mac = encrypted
            .windows(5)
            .position(|bytes| bytes == b"\n--- ")
            .expect("the header has a MAC line");
        assert!(mac < header);
        // A base64 character of the MAC itself, not its line's shape.
        encrypted[mac + 5] ^= 1;
        assert_eq!(
            cut_failure(&encrypted, encrypted.len(), "correct horse battery staple"),
            "the backup's encryption header is corrupt"
        );

        // A stream that does not begin an age file is the header's corruption
        // too, not a key that does not open it.
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let error = db::backup::decrypt_all(&right, b"not an age file at all").unwrap_err();
        assert_eq!(
            error.to_string(),
            "the backup's encryption header is corrupt"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn a_seal_whose_identity_is_not_a_key_is_unreadable() {
    let trailer = car::TrailerRecord::new(1, 2, [3; 32]).sealed(car::Seal {
        sig_type: "EdDSA".to_owned(),
        identity: b"not-a-public-key".to_vec(),
        value: vec![1],
    });
    let error = db::backup::verify_seal(&trailer).unwrap_err();
    assert_eq!(
        error.to_string(),
        "backup trailer seal names EdDSA, but its identity is not a public key of that type"
    );
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_key_a_file_does_not_need_or_does_not_match_is_refused() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        let plaintext = export(&database, false).await.unwrap();
        let recipient = key();
        let cipher = Cipher::parse(&[recipient.to_public().to_string()], None)
            .unwrap()
            .unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, plaintext.clone())
            .await
            .unwrap();
        let magic = db::backup::AGE_MAGIC.len();

        // An encrypted file with no key: refused from its first bytes alone.
        let error = db::backup::choose(&encrypted[..magic], None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the backup is encrypted: give its identity with --identity (--key-identity for a \
             client backup command) or the FFI identity option, or its passphrase with \
             --passphrase-file"
        );
        // A plaintext file with a key: refused too.
        let (_kept, path) = identity_file(&[&key()]);
        let error = db::backup::choose(&plaintext[..magic], Some(identities(&path))).unwrap_err();
        assert_eq!(
            error.to_string(),
            "this backup is not encrypted: an identity or passphrase was given for a file that \
             has none"
        );
        // The right file with an identity that is not the recipient's.
        let error = db::backup::decrypt_all(&identities(&path), &encrypted).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the backup's identity does not decrypt it"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.recipients")]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn a_malformed_recipient_a_double_cipher_and_a_missing_passphrase_file_are_refused() {
    let error = Cipher::parse(&["not-a-recipient".to_owned()], None).unwrap_err();
    assert_eq!(error.to_string(), "invalid age recipient: not-a-recipient");

    let passphrase = SecretString::from("x".to_owned());
    let both = Cipher::parse(&[key().to_public().to_string()], Some(passphrase)).unwrap_err();
    assert_eq!(
        both.to_string(),
        "an encrypted backup takes age recipients or a passphrase, not both"
    );

    let missing = db::backup::passphrase(Some(std::path::Path::new("/nonexistent/p"))).unwrap_err();
    assert!(
        missing
            .to_string()
            .starts_with("failed to read the passphrase file /nonexistent/p: "),
        "{missing}"
    );
    // A passphrase file holding nothing, or only its newline, is refused
    // rather than taken as no passphrase: that would let an export fall back
    // to plaintext, and age would encrypt to a secret anyone knows
    // (`defra.backup.car.encrypt.passphrase`).
    let directory = tempfile::tempdir().unwrap();
    for (name, text) in [("empty.txt", ""), ("newline.txt", "\n")] {
        let path = directory.path().join(name);
        std::fs::write(&path, text).unwrap();
        let error = db::backup::passphrase(Some(&path)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the backup passphrase is empty",
            "{name}"
        );
    }
    assert!(Cipher::parse(&[], None).unwrap().is_none());

    // An empty passphrase is refused at the encryption boundary, whichever
    // path built the cipher.
    workers::block_on(async {
        for cipher in [
            Cipher::Passphrase(SecretString::from(String::new())),
            Cipher::parse(&[], Some(SecretString::from(String::new())))
                .unwrap()
                .unwrap(),
        ] {
            let error = db::backup::encrypt_all(None, &cipher, b"plaintext".to_vec())
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "the backup passphrase is empty");
        }
    })
    .unwrap();
}

/// `trailer`, sealed by `identity`.
fn sealed(trailer: &car::TrailerRecord, identity: RawIdentity) -> car::TrailerRecord {
    let signer = db::backup::NodeSigner::local(Arc::new(identity)).unwrap();
    let seal = workers::block_on(signer.seal(trailer))
        .unwrap()
        .unwrap()
        .expect("sealed");
    trailer.clone().sealed(seal)
}

/// The trailer a file holds, read back.
fn trailer_of(file: &[u8]) -> car::TrailerRecord {
    let mut reader = car::ArchiveReader::new(car::ReaderOptions::default()).unwrap();
    reader.feed(file).unwrap();
    while let Some(event) = reader.next_event().unwrap() {
        if let car::Event::Trailer { record, .. } = event {
            return record;
        }
    }
    panic!("no trailer")
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn the_node_identity_seals_the_trailer_and_verify_names_it() {
    workers::block_on(async {
        let (database, runner) = users().await;
        add_user(&runner, "Ada").await;
        let identity = RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
        let did = identity.did().unwrap().to_string();
        let public_key = identity.pub_key().to_hex_string();

        let trailer = sealed(
            &trailer_of(&export(&database, false).await.unwrap()),
            identity,
        );
        let seal = trailer.seal.clone().expect("sealed");
        assert_eq!(seal.sig_type, "EdDSA");
        assert_eq!(
            std::str::from_utf8(&seal.identity).unwrap(),
            public_key,
            "a block signature header's identity"
        );
        assert_eq!(
            db::backup::verify_seal(&trailer).unwrap(),
            Some(did.clone())
        );
        assert_eq!(
            db::backup::verify_seal_as(&trailer, &did).unwrap(),
            Some(did)
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn a_seal_over_other_claims_or_by_another_key_does_not_verify() {
    let identity = RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
    let did = identity.did().unwrap().to_string();
    let signer = db::backup::NodeSigner::local(Arc::new(identity)).unwrap();
    let trailer = car::TrailerRecord::new(1, 2, [3; 32]);
    let seal = workers::block_on(signer.seal(&trailer))
        .unwrap()
        .unwrap()
        .expect("sealed");

    // Other claims under the same seal: the signature was over the first
    // trailer's bytes.
    let tampered = car::TrailerRecord::new(2, 2, [3; 32]).sealed(seal.clone());
    let error = db::backup::verify_seal(&tampered).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("backup trailer seal does not verify: signed by {did}")
    );

    // A signer the caller names that is not the seal's.
    let other = RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
    let other_did = other.did().unwrap().to_string();
    let error = db::backup::verify_seal_as(&trailer.clone().sealed(seal), &other_did).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("backup trailer seal is signed by {did}, not by {other_did}")
    );

    // A file with no seal, held to a signer: refused naming the file.
    let db::Error::Backup(error) = db::backup::verify_seal_as(&trailer, &other_did).unwrap_err()
    else {
        panic!("a backup refusal")
    };
    assert_eq!(
        db::backup::seal_refusal(&error, std::path::Path::new("backup.car")).unwrap(),
        format!("backup backup.car is not sealed, and --signer names {other_did}")
    );
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn a_seal_names_an_algorithm_a_reader_cannot_verify() {
    let trailer = car::TrailerRecord::new(1, 2, [3; 32]).sealed(car::Seal {
        sig_type: "Pauli".to_owned(),
        identity: b"key".to_vec(),
        value: vec![1],
    });
    let error = db::backup::verify_seal(&trailer).unwrap_err();
    assert_eq!(
        error.to_string(),
        "backup trailer seal names Pauli, which this backup's reader cannot verify"
    );
}

/// A seal's algorithm is decided before its identity's bytes are read: one
/// naming an algorithm this version cannot verify says so, whatever its
/// identity holds (`defra.backup.car.seal`).
#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn a_seal_of_an_unknown_algorithm_names_it_whatever_its_identity_holds() {
    let trailer = car::TrailerRecord::new(1, 2, [3; 32]).sealed(car::Seal {
        sig_type: "Pauli".to_owned(),
        identity: vec![0xff, 0xfe],
        value: vec![1],
    });
    let error = db::backup::verify_seal(&trailer).unwrap_err();
    assert_eq!(
        error.to_string(),
        "backup trailer seal names Pauli, which this backup's reader cannot verify"
    );
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn an_unsealed_file_verifies_and_a_sealed_one_holds_its_seal() {
    workers::block_on(async {
        // A node without an identity writes no seal, and its file verifies
        // with no signer named.
        let (plain, runner) = users().await;
        add_user(&runner, "Ada").await;
        let file = export(&plain, false).await.unwrap();
        assert!(trailer_of(&file).seal.is_none());
        let mut verifier = db::backup::Verifier::new(true);
        let mut verify = verifier.file().unwrap();
        verify.feed(&file).unwrap();
        assert_eq!(verify.finish().unwrap().1, None);

        // A node with an identity: its file carries the seal, and verifying
        // it names the signer. The export seals the trailer it finishes, so
        // the file's own trailer is checked.
        let identity = RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
        let did = identity.did().unwrap().to_string();
        let (_, sealed, runner) = super::backup_export::node_in(
            "type User { name: String }",
            DbOptions::new()
                .with_development(true)
                .with_node_identity(identity),
        )
        .await;
        add_user(&runner, "Ada").await;
        let file = export(&sealed, false).await.unwrap();
        assert!(trailer_of(&file).seal.is_some(), "the export seals it");
        let mut verifier = db::backup::Verifier::new(true);
        let mut verify = verifier.file().unwrap();
        verify.feed(&file).unwrap();
        assert_eq!(verify.finish().unwrap().1, Some(did));
    })
    .unwrap();
}

/// A remote signer that signs with a key it holds, as a node whose identity is
/// registered to a service rather than held here does
/// (`defra.backup.car.seal`).
struct ServiceSigner<K>(K);

impl<K> defra_core::signing::RemoteSigner for ServiceSigner<K>
where
    K: crypto::PrivateKey + Send + Sync,
{
    fn sign_sync(
        &self,
        data: &[u8],
        _: Option<&defra_core::signing::SigningAuthorization>,
    ) -> defra_core::Result<Vec<u8>> {
        self.0
            .sign(data)
            .map_err(|error| defra_core::Error::RemoteSigning(error.to_string()))
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn local_and_remote_hybrid_seals_require_both_halves() {
    use crypto::keys::hybrid::Ed25519MlDsa65PrivateKey;
    use defra_core::signing::SigningKeyType;

    let mut seeds = [7; 64];
    seeds[32..].fill(9);
    let identity = RawIdentity::from_bytes(crypto::KeyType::Ed25519MlDsa65, &seeds).unwrap();
    let did = identity.did().unwrap().to_string();
    let key = Ed25519MlDsa65PrivateKey::from_bytes(&seeds).unwrap();
    let remote = db::backup::NodeSigner::remote(
        SigningKeyType::Ed25519MlDsa65,
        hex::encode(key.public_key().raw()),
        Arc::new(ServiceSigner(key)),
    )
    .unwrap();
    let trailer = car::TrailerRecord::new(1, 2, [3; 32]);
    let local = sealed(&trailer, identity);
    let seal = workers::block_on(remote.seal(&trailer))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(seal.sig_type, "EdDSA-MLDSA65");
    assert_eq!(local.seal.as_ref(), Some(&seal));
    assert_eq!(db::backup::verify_seal(&local).unwrap(), Some(did.clone()));
    for index in [0, 64] {
        let mut invalid = seal.clone();
        invalid.value[index] ^= 1;
        let error = db::backup::verify_seal(&trailer.clone().sealed(invalid)).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("backup trailer seal does not verify: signed by {did}")
        );
    }
}

/// A node whose identity is a registered remote signer seals its export, and a
/// node that names one no process can reach refuses rather than writing an
/// unsealed file it meant to seal (`defra.backup.car.seal`).
#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn a_registered_remote_signer_seals_an_export_and_a_missing_one_refuses() {
    workers::block_on(async {
        let key = crypto::generate_ed25519().unwrap();
        let signer = Arc::new(ServiceSigner(key.clone()));
        let public = key.public_key();
        let did = public.did().unwrap().to_string();
        let public_key_hex = hex::encode(public.raw());
        let config = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: Vec::new(),
            public_key_bytes: public.raw_owned(),
            public_key_hex,
            remote_signer: Some(signer.clone() as Arc<dyn defra_core::signing::RemoteSigner>),
            signing_authorization: None,
        };
        let _hold = defra_core::signing::IdentityHold::new(&did, config).unwrap();

        let (_, database, runner) = super::backup_export::node_in(
            "type User { name: String }",
            DbOptions::new()
                .with_development(true)
                .with_node_identity_did(did.clone()),
        )
        .await;
        add_user(&runner, "Ada").await;
        let file = export(&database, false).await.unwrap();
        let trailer = trailer_of(&file);
        assert!(trailer.seal.is_some(), "the signer's seal is in the file");
        assert_eq!(
            db::backup::verify_seal(&trailer).unwrap(),
            Some(did.clone()),
            "and names the identity it is registered to"
        );

        // An identity registered nowhere this process can reach: the export
        // says so rather than writing a file with no seal.
        let (_, unreachable, runner) = super::backup_export::node_in(
            "type User { name: String }",
            DbOptions::new()
                .with_development(true)
                .with_node_identity_did("did:key:z6Mkm9gM7D2F5cJ8rP3tV6wX1yZ4aB7cE2fH9kL3nQ5sU8vW"),
        )
        .await;
        add_user(&runner, "Ada").await;
        let error = export(&unreachable, false).await.unwrap_err().to_string();
        assert!(
            error.contains("registered nowhere this node can reach"),
            "{error}"
        );
    })
    .unwrap();
}

/// The file at `path`, holding `bytes`.
fn write_file(path: &std::path::Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}

/// A file cut anywhere in its plaintext is truncated to a length probe too:
/// the HTTP client learns an encrypted file's length from its last chunk
/// alone, and a cut reaches age as a last chunk that does not check
/// (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_file_cut_anywhere_is_truncated_to_a_length_probe() {
    let (encrypted, _header, first) =
        workers::block_on(chunked("correct horse battery staple")).unwrap();
    let chunk = (64 << 10) + 16;
    // A cut in the middle of the plaintext, at a chunk boundary, and one to
    // three bytes from the end: each is the cut text.
    let mut cuts = vec![(first + chunk) + chunk / 2, first + 2 * chunk];
    cuts.extend((1..=3).map(|back| encrypted.len() - back));
    for keep in cuts {
        let probe = probe_failure(&encrypted, keep, "correct horse battery staple");
        assert_eq!(
            probe,
            "the encrypted backup is truncated",
            "cut to {keep} of {} bytes",
            encrypted.len()
        );
        // A read of the same cut says the same thing.
        assert_eq!(
            cut_failure(&encrypted, keep, "correct horse battery staple"),
            probe,
            "a read agrees at {keep}"
        );
    }
}

/// A tampered last chunk says the same thing wherever the length is probed:
/// the HTTP client learns a file's length from its last chunk alone, and an
/// in-process read walks it. Both are age's "decryption error", never
/// "truncated" (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_tampered_last_chunk_says_the_same_thing_to_a_length_probe_and_a_read() {
    workers::block_on(async {
        let (mut encrypted, header, _first) = chunked("correct horse battery staple").await;
        // The last byte of the file's last chunk flipped: the chunk is whole,
        // so it is altered ciphertext, not a cut.
        let last = encrypted.len() - 1;
        assert!(last > header);
        encrypted[last] ^= 0x01;

        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("tampered.car");
        write_file(&file, &encrypted);

        // The probe the HTTP client makes: a seek to the end opens the last
        // chunk alone.
        let mut decrypted = db::backup::decrypt(None, file, right.clone());
        let probe = decrypted.length().await.unwrap_err().to_string();
        // An in-process read walks the chunks.
        let read = db::backup::decrypt_all(&right, &encrypted)
            .unwrap_err()
            .to_string();
        assert_eq!(probe, "the backup's encryption failed: decryption error");
        assert_eq!(read, probe, "one text for one failure");
    })
    .unwrap();
}

/// A length probe after the reader reached its end rewinds it, so the pieces
/// after the probe are the whole file; repeated reads at the end stay ended.
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_length_probe_after_the_end_reads_from_the_start_again() {
    workers::block_on(async {
        let (encrypted, _, _) = chunked("correct horse battery staple").await;
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("whole.car");
        write_file(&file, &encrypted);
        let mut decrypted = db::backup::decrypt(None, file, right);
        let mut first = Vec::new();
        while let Some(piece) = decrypted.next().await.unwrap() {
            first.extend_from_slice(&piece);
        }
        assert!(decrypted.next().await.unwrap().is_none(), "ended");
        assert!(decrypted.next().await.unwrap().is_none(), "still ended");
        let length = decrypted.length().await.unwrap();
        assert_eq!(length as usize, 4 * (64 << 10));
        let mut again = Vec::new();
        while let Some(piece) = decrypted.next().await.unwrap() {
            again.extend_from_slice(&piece);
        }
        assert_eq!(again, first, "the probe rewound the reader");
    })
    .unwrap();
}

/// A read of a decryption dropped while its blocking chunk job is still
/// reading never answers the file's end: the reader went with the job, so
/// every later call says the decryption was cut short rather than reporting a
/// plaintext nobody read (`defra.backup.car.encrypt`).
#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_decryption_whose_read_was_dropped_refuses_instead_of_ending() {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    workers::block_on(async {
        let (encrypted, _, first) = chunked("correct horse battery staple").await;
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("backup.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo makes the FIFO");
        struct Release {
            go: Arc<AtomicBool>,
        }
        impl Drop for Release {
            fn drop(&mut self) {
                self.go.store(true, Ordering::Release);
            }
        }
        let go = Arc::new(AtomicBool::new(false));
        let release = Release {
            go: Arc::clone(&go),
        };
        let go_writer = Arc::clone(&go);
        let writer = {
            let prefix = encrypted[..first].to_vec();
            let fifo = fifo.clone();
            std::thread::spawn(move || {
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&fifo)
                    .expect("the writer opens the FIFO");
                out.write_all(&prefix).unwrap();
                out.flush().unwrap();
                while !go_writer.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                drop(out);
            })
        };
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let mut decrypted = db::backup::decrypt(None, fifo, right);
        decrypted.open().await.unwrap();
        let mut piece = Box::pin(decrypted.next());
        let polled = futures_lite::future::poll_once(piece.as_mut()).await;
        assert!(polled.is_none(), "the chunk job waits on the FIFO");
        drop(piece);
        let error = decrypted.next().await.unwrap_err().to_string();
        assert_eq!(
            error,
            "the backup's decryption was cut short before its plaintext ended"
        );
        // The length probe refuses the same way, and the decryption stays
        // refused: a truncated file never passes as one read whole.
        let error = decrypted.length().await.unwrap_err().to_string();
        assert_eq!(
            error,
            "the backup's decryption was cut short before its plaintext ended"
        );
        drop(release);
        writer.join().unwrap();
    })
    .unwrap();
}

/// A cut file says truncated to both surfaces of one decryption, one byte off
/// its end and at a whole chunk's boundary: the length probe and the next
/// piece agree, so a client that probes a length before it imports refuses
/// what the import would (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_cut_file_is_truncated_to_a_length_probe_and_a_read() {
    workers::block_on(async {
        let (encrypted, _header, first) = chunked("correct horse battery staple").await;
        let chunk = (64 << 10) + 16;
        assert!(encrypted.len() > first + 3 * chunk, "several chunks");
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        // One byte off the end, and a whole chunk with its tag, the boundary
        // after which every chunk of the file is gone.
        for keep in [encrypted.len() - 1, first + 2 * chunk] {
            let file = directory.path().join(format!("cut-{keep}.car"));
            write_file(&file, &encrypted[..keep]);
            let mut probe = db::backup::decrypt(None, file.clone(), right.clone());
            let length = probe.length().await.unwrap_err().to_string();
            let mut piece = db::backup::decrypt(None, file, right.clone());
            // A read of the same cut walks every chunk before it says so.
            let read = loop {
                match piece.next().await {
                    Ok(Some(_)) => continue,
                    Ok(None) => panic!("a cut file read to its end at {keep}"),
                    Err(error) => break error.to_string(),
                }
            };
            assert_eq!(
                length,
                "the encrypted backup is truncated",
                "the probe at {keep} of {}",
                encrypted.len()
            );
            assert_eq!(read, length, "the read at {keep}");
        }
    })
    .unwrap();
}

/// A reader that fails with an I/O error of its own is the reader's, not a
/// header that does not parse: the refusal keeps its text
/// (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn an_io_failure_inside_the_header_keeps_its_own_text() {
    /// Fails after its first bytes, as a broken pipe or a media error does.
    struct Breaks;
    impl std::io::Read for Breaks {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let magic = db::backup::AGE_MAGIC;
            let len = magic.len().min(buf.len());
            buf[..len].copy_from_slice(&magic[..len]);
            Err(std::io::Error::other("the disk gave up"))
        }
    }
    let (_kept, path) = passphrase_file("correct horse battery staple");
    let identities = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
        .unwrap()
        .unwrap();
    let error = match identities.open(Breaks) {
        Ok(_) => panic!("the reader failed"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.starts_with("the backup's encryption failed: the disk gave up"),
        "{error}"
    );
}

/// A passphrase file holding a work factor age refuses is the file's own
/// refusal, not the caller's key's: the text says what age found
/// (`defra.backup.car.encrypt.passphrase`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn a_passphrase_file_of_excessive_work_names_the_work_not_the_key() {
    workers::block_on(async {
        let plaintext = vec![7u8; 4096];
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let passphrase = db::backup::passphrase(Some(&path)).unwrap();
        let cipher = Cipher::parse(&[], passphrase).unwrap().unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, plaintext)
            .await
            .unwrap();
        // The work factor past what age accepts, the passphrase unchanged: the
        // refusal can only be the work, and it says so.
        let excessive = with_work_factor(&encrypted, 30);
        let (_other, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let error = db::backup::decrypt_all(&right, &excessive)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("the backup's encryption failed: Excessive work parameter"),
            "{error}"
        );
        // The right file still opens: the work was the refusal.
        assert!(db::backup::decrypt_all(&right, &encrypted).is_ok());
    })
    .unwrap();
}

/// `encrypted`, its scrypt stanza's `log_n` argument replaced by `log_n`.
fn with_work_factor(encrypted: &[u8], log_n: u8) -> Vec<u8> {
    // The stanza's line is `-> scrypt <salt> <log_n>`, one line of the header:
    // the last field is the work factor.
    let header_end = encrypted
        .windows(5)
        .position(|window| window == b"\n--- ")
        .expect("a header MAC line");
    let line_start = encrypted
        .windows(9)
        .position(|window| window == b"-> scrypt")
        .expect("a scrypt stanza");
    assert!(line_start < header_end);
    let line_end = line_start
        + encrypted[line_start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .expect("the stanza line ends");
    let line = std::str::from_utf8(&encrypted[line_start..line_end]).expect("a UTF-8 line");
    let fields: Vec<&str> = line.split(' ').collect();
    assert_eq!(fields.len(), 4, "{line}");
    assert_eq!(fields[0], "->");
    assert_eq!(fields[1], "scrypt");
    let rewritten = format!("-> scrypt {} {}", fields[2], log_n);
    let mut replaced = Vec::with_capacity(encrypted.len());
    replaced.extend_from_slice(&encrypted[..line_start]);
    replaced.extend_from_slice(rewritten.as_bytes());
    replaced.extend_from_slice(&encrypted[line_end..]);
    replaced
}

/// An environment a test names itself, so no test reads the process's
/// `DEFRA_BACKUP_IDENTITY` or `DEFRA_BACKUP_PASSPHRASE`
/// (`defra.backup.car.encrypt.keys`).
#[derive(Default)]
struct Named {
    passphrase: Option<String>,
    identity: Option<std::path::PathBuf>,
}

impl db::backup::KeyEnvironment for Named {
    fn passphrase(&self) -> db::Result<Option<String>> {
        Ok(self.passphrase.clone())
    }

    fn identity(&self) -> Option<std::path::PathBuf> {
        self.identity.clone()
    }
}

/// An environment with an invalid `DEFRA_BACKUP_PASSPHRASE`: the value itself
/// is not echoed (`defra.backup.car.encrypt.passphrase`).
struct InvalidPassphrase;

impl db::backup::KeyEnvironment for InvalidPassphrase {
    fn passphrase(&self) -> db::Result<Option<String>> {
        Err(db::backup::BackupError::EnvironmentPassphrase.into())
    }

    fn identity(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// An invalid environment passphrase refuses an export rather than writing
/// plaintext, and stays distinct from unset; a plaintext import does not open
/// it, while an encrypted one refuses it (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_invalid_environment_passphrase_refuses_an_export_and_no_plaintext_import() {
    let error = db::backup::keys_with(None, None, &[], false, &InvalidPassphrase).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the backup's passphrase environment variable is not valid UTF-8"
    );
    let identities = db::backup::identities_for_with(None, None, &InvalidPassphrase)
        .unwrap()
        .expect("the environment names a passphrase");
    assert!(
        matches!(
            db::backup::choose(b"not an age file", Some(identities.clone())).unwrap(),
            db::backup::Reading::Plaintext
        ),
        "a plaintext file opens no environment passphrase"
    );
    let error = db::backup::decrypt_all(&identities, db::backup::AGE_MAGIC).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the backup's passphrase environment variable is not valid UTF-8"
    );
}

/// An explicitly empty environment passphrase refuses an export and an
/// encrypted file, stays distinct from unset, and a plaintext file still
/// ignores it (`defra.backup.car.encrypt.passphrase`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn an_empty_environment_passphrase_refuses_an_export_and_an_encrypted_open() {
    let empty = Named {
        passphrase: Some(String::new()),
        ..Default::default()
    };
    let error = db::backup::environment_passphrase_with(&empty).unwrap_err();
    assert_eq!(error.to_string(), "the backup passphrase is empty");
    let error = db::backup::keys_with(None, None, &[], false, &empty).unwrap_err();
    assert_eq!(error.to_string(), "the backup passphrase is empty");

    let identities = db::backup::identities_for_with(None, None, &empty)
        .unwrap()
        .expect("the environment names an empty passphrase");
    assert!(
        matches!(
            db::backup::choose(b"not an age file", Some(identities.clone())).unwrap(),
            db::backup::Reading::Plaintext
        ),
        "a plaintext file opens no environment passphrase"
    );
    let error = db::backup::decrypt_all(&identities, db::backup::AGE_MAGIC).unwrap_err();
    assert_eq!(error.to_string(), "the backup passphrase is empty");

    let prompted = Named {
        passphrase: Some("from the environment".into()),
        ..Default::default()
    };
    let (cipher, parents) = db::backup::keys_with(None, None, &[], false, &prompted).unwrap();
    assert!(matches!(cipher, Some(Cipher::Passphrase(_))));
    assert!(parents.is_none());
    let (cipher, parents) =
        db::backup::keys_with(None, None, &[], false, &Named::default()).unwrap();
    assert!(cipher.is_none());
    assert!(parents.is_none());
}

/// A decryption whose open was refused can be opened again and gives the
/// same refusal; it never reports success without a reader
/// (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_decryption_whose_open_failed_can_be_opened_again() {
    workers::block_on(async {
        let (encrypted, _, _) = chunked("correct horse battery staple").await;
        let (_kept, right_path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&right_path)).unwrap())
            .unwrap()
            .unwrap();
        let (_other_kept, wrong_path) = passphrase_file("wrong");
        let wrong = Identities::load(None, db::backup::passphrase(Some(&wrong_path)).unwrap())
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("encrypted.car");
        write_file(&file, &encrypted);
        assert!(db::backup::decrypt_all(&right, &encrypted).is_ok());

        let mut decrypted = db::backup::decrypt(None, file.clone(), right.clone());
        decrypted.open().await.unwrap();
        decrypted.open().await.unwrap();
        let mut whole = Vec::new();
        while let Some(piece) = decrypted.next().await.unwrap() {
            whole.extend_from_slice(&piece);
        }
        assert!(!whole.is_empty(), "repeated opens kept the reader");

        let mut decrypted = db::backup::decrypt(None, file.clone(), wrong);
        let first = decrypted.open().await.unwrap_err().to_string();
        assert_eq!(first, "the passphrase does not decrypt the backup");
        let second = decrypted.open().await.unwrap_err().to_string();
        assert_eq!(
            second, first,
            "a second open reported success after the first was refused"
        );
        let read = decrypted.next().await.unwrap_err().to_string();
        assert_eq!(read, first);

        // A failure before the file opens is retried, not hidden: removing
        // the file makes the next open fail to read it rather than succeed.
        let missing = directory.path().join("missing.car");
        let mut decrypted = db::backup::decrypt(None, missing.clone(), right.clone());
        let first = decrypted.open().await.unwrap_err().to_string();
        assert!(
            first.starts_with("failed to read "),
            "the missing file's refusal: {first}"
        );
        let second = decrypted.open().await.unwrap_err().to_string();
        assert!(
            second.starts_with("failed to read "),
            "a second open hid the missing file: {second}"
        );
    })
    .unwrap();
}

/// An open dropped while its blocking job runs is never reported as a
/// successful open by a later call (`defra.backup.car.encrypt`).
#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_decryption_whose_open_was_dropped_refuses_a_later_open() {
    use std::io::Write as _;
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("open.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo makes the FIFO");
        let (_kept, path) = passphrase_file("correct horse battery staple");
        let right = Identities::load(None, db::backup::passphrase(Some(&path)).unwrap())
            .unwrap()
            .unwrap();
        let mut decrypted = db::backup::decrypt(None, fifo.clone(), right);
        let mut opening = Box::pin(decrypted.open());
        let polled = futures_lite::future::poll_once(opening.as_mut()).await;
        assert!(polled.is_none(), "the open job waits on the FIFO");
        drop(opening);
        // Unblock the open job's thread before leaving the test.
        let writer = std::thread::spawn(move || {
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .open(&fifo)
                .expect("the writer opens the FIFO");
            out.write_all(b"").unwrap();
        });
        let error = decrypted.open().await.unwrap_err().to_string();
        assert_eq!(
            error,
            "the backup's decryption was cut short before its plaintext ended"
        );
        writer.join().unwrap();
    })
    .unwrap();
}

/// One environment identity opens every encrypted member of a chain after its
/// first resolution, so removing the file after the first member leaves the
/// later one readable (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_environment_identity_is_resolved_once_for_later_encrypted_members() {
    workers::block_on(async {
        let (directory, path) = identity_file(&[&key()]);
        let environment = Named {
            passphrase: None,
            identity: Some(path.clone()),
        };
        let identities = db::backup::identities_for_with(None, None, &environment)
            .unwrap()
            .expect("the environment names an identity");
        // Encrypt to the identity in the file, not the fresh key above.
        let file_keys = std::fs::read_to_string(&path).unwrap();
        let secret = file_keys
            .lines()
            .find(|line| line.starts_with("AGE-SECRET-KEY-"))
            .unwrap();
        let file_key: age::x25519::Identity = secret.parse().unwrap();
        let cipher = Cipher::parse(&[file_key.to_public().to_string()], None)
            .unwrap()
            .unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, b"member".to_vec())
            .await
            .unwrap();
        assert_eq!(
            db::backup::decrypt_all(&identities, &encrypted).unwrap(),
            b"member"
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            db::backup::decrypt_all(&identities, &encrypted).unwrap(),
            b"member",
            "the resolved environment identity is reused"
        );
        drop(directory);
    })
    .unwrap();
}

/// A passphrase file is read once for the cipher and the parents' key, and
/// the environment's keys are the caller's own only when it names neither,
/// and are never opened for a full export
/// (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn the_environment_only_serves_an_export_that_names_no_key() {
    let missing = Named {
        identity: Some("/nonexistent/identity.txt".into()),
        ..Default::default()
    };
    // A full export names no parent, so an environment identity that does not
    // exist opens nothing and refuses nothing.
    let (cipher, parents) = db::backup::keys_with(None, None, &[], false, &missing).unwrap();
    assert!(cipher.is_none(), "no passphrase is named");
    assert!(parents.is_none(), "a full export opens no key");

    // An export that names a parent takes the environment's lazy identity,
    // and its absence is refused when an encrypted parent is opened, not before.
    let (_cipher, parents) = db::backup::keys_with(None, None, &[], true, &missing).unwrap();
    let parents = parents.expect("the environment names an identity");
    let error = workers::block_on(async {
        let cipher = Cipher::parse(&[], Some(SecretString::from("secret".to_owned())))
            .unwrap()
            .unwrap();
        let encrypted = db::backup::encrypt_all(None, &cipher, b"parent".to_vec())
            .await
            .unwrap();
        db::backup::decrypt_all(&parents, &encrypted).unwrap_err()
    })
    .unwrap();
    assert!(
        error
            .to_string()
            .starts_with("failed to read the identity file /nonexistent/identity.txt: "),
        "{error}"
    );

    // A key the caller names keeps the environment's out: the environment's
    // passphrase does not become a cipher beside the caller's identity.
    let prompted = Named {
        passphrase: Some("from the environment".into()),
        ..Default::default()
    };
    let (_kept, identity) = identity_file(&[&key()]);
    let (cipher, named) =
        db::backup::keys_with(None, Some(identity), &[], true, &prompted).unwrap();
    assert!(cipher.is_none(), "the environment's passphrase is not used");
    assert!(named.is_some(), "the named identity is the one loaded");
}

/// A passphrase FIFO is read once, serving the cipher and the parents' key
/// alike: a second read would block or read another secret
/// (`defra.backup.car.encrypt.keys`).
#[cfg(unix)]
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_passphrase_fifo_is_read_once_for_the_cipher_and_parents() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("passphrase.fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo exits successfully");
    let writer = std::process::Command::new("sh")
        .arg("-c")
        .arg(r#"exec 3>"$1" || exit 1; rm "$1" || exit 1; printf 'one secret\n' >&3"#)
        .arg("sh")
        .arg(&fifo)
        .spawn()
        .expect("the writer starts");
    let none = Named::default();
    let (cipher, parents) = db::backup::keys_with(Some(&fifo), None, &[], true, &none).unwrap();
    assert!(cipher.is_some(), "the cipher holds the one secret");
    assert!(parents.is_some(), "the one read served the parents too");
    let output = writer.wait_with_output().unwrap();
    assert!(output.status.success(), "the FIFO writer succeeds");
    assert!(!fifo.exists(), "the FIFO is one-shot");
}

/// The environment's keys are not a key the caller named: a plaintext file is
/// read as it is with them, and refused with one the caller named
/// (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_environment_key_never_refuses_a_plaintext_file() {
    let (directory, identity) = identity_file(&[&key()]);
    let environment = Named {
        identity: Some(identity.clone()),
        passphrase: None,
    };
    // A command that names no key reads the environment's; one that names one
    // reads that, and the environment's is not opened beside it.
    let named = db::backup::identities_for_with(
        Some(directory.path().join("named.txt")),
        None,
        &environment,
    );
    assert!(named
        .unwrap_err()
        .to_string()
        .starts_with("failed to read the identity file "));

    let from_environment = db::backup::identities_for_with(None, None, &environment)
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            db::backup::choose(b"not an age file", Some(from_environment)).unwrap(),
            db::backup::Reading::Plaintext
        ),
        "a key the environment names is no key the caller named"
    );
    let named = db::backup::identities_for_with(None, None, &Named::default()).unwrap();
    assert!(named.is_none(), "no key is named anywhere");

    // A command that names both reads the identity alone: the identity is the
    // credential it reads with, so a passphrase file it makes unnecessary is
    // never opened, and one that is missing refuses nothing
    // (`defra.backup.car.encrypt.keys`).
    let (directory, identity) = identity_file(&[&key()]);
    let both = db::backup::identities_for_with(
        Some(identity),
        Some(&directory.path().join("missing-passphrase.txt")),
        &Named::default(),
    )
    .unwrap();
    assert!(both.is_some(), "the identity is the one read");
    // A key file the caller names, on a plaintext file, is still refused.
    let error = db::backup::choose(
        b"not an age file",
        db::backup::identities_for_with(
            None,
            Some(&directory.path().join("keys.txt")),
            &Named::default(),
        )
        .unwrap(),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("this backup is not encrypted"),
        "{error}"
    );
}

/// A named cipher is the one the export uses: a recipient keeps the
/// environment's passphrase out of the cipher and the environment's identity
/// serving the parents, and a named identity keeps the passphrase out of it
/// (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_named_cipher_keeps_the_environment_out_of_it() {
    let prompted = Named {
        passphrase: Some("from the environment".into()),
        ..Default::default()
    };
    // A recipient and the environment's passphrase: the recipient is the
    // cipher, and naming both would be refused if the passphrase counted.
    let recipient = key().to_public().to_string();
    let (cipher, _) = db::backup::keys_with(
        None,
        None,
        std::slice::from_ref(&recipient),
        false,
        &prompted,
    )
    .unwrap();
    assert!(
        matches!(cipher, Some(Cipher::Recipients(_))),
        "the recipient is the cipher, not a second one beside it"
    );

    // The same recipient with the environment's identity file and a parent:
    // the environment's identity opens the parents, and the cipher is still
    // the recipient.
    let (_kept, identity) = identity_file(&[&key()]);
    let with_identity = Named {
        passphrase: Some("from the environment".into()),
        identity: Some(identity),
    };
    let (cipher, parents) =
        db::backup::keys_with(None, None, &[recipient], true, &with_identity).unwrap();
    assert!(
        matches!(cipher, Some(Cipher::Recipients(_))),
        "the recipient stays the cipher"
    );
    assert!(
        parents.is_some(),
        "the environment's identity opened the parents"
    );

    // A named identity keeps the environment's passphrase out of the cipher.
    let (_kept, identity) = identity_file(&[&key()]);
    let (cipher, named) =
        db::backup::keys_with(None, Some(identity), &[], true, &prompted).unwrap();
    assert!(cipher.is_none(), "the environment's passphrase is not used");
    assert!(named.is_some(), "the named identity is the one loaded");
}

/// The environment's passphrase is the cipher of an export that names none,
/// and only then (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn the_environment_passphrase_encrypts_only_an_export_that_names_no_cipher() {
    let prompted = Named {
        passphrase: Some("from the environment".into()),
        ..Default::default()
    };
    // No flag names a key, so the environment's passphrase stands in.
    let (cipher, parents) = db::backup::keys_with(None, None, &[], false, &prompted).unwrap();
    assert!(
        matches!(cipher, Some(Cipher::Passphrase(_))),
        "the environment's passphrase encrypts"
    );
    assert!(parents.is_none());
}

/// A remote signer that signals when signing begins, waits for the test to let
/// it answer, and signals when its signing future is dropped.
struct GatedSigner {
    key: crypto::Ed25519PrivateKey,
    entered: Arc<regolith::sync::Event>,
    dropped: Arc<regolith::sync::Event>,
    release: Arc<regolith::sync::Event>,
}

/// Sets `event` when the signing future is dropped, however it ends.
struct Dropped(Arc<regolith::sync::Event>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.set();
    }
}

impl defra_core::signing::RemoteSigner for GatedSigner {
    fn sign_sync(
        &self,
        data: &[u8],
        _: Option<&defra_core::signing::SigningAuthorization>,
    ) -> defra_core::Result<Vec<u8>> {
        self.key
            .sign(data)
            .map_err(|error| defra_core::Error::RemoteSigning(error.to_string()))
    }

    fn sign_batch(
        &self,
        payloads: Vec<Arc<[u8]>>,
        _: Option<defra_core::signing::SigningAuthorization>,
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'static, Vec<defra_core::Result<Vec<u8>>>> {
        let key = self.key.clone();
        let entered = Arc::clone(&self.entered);
        let dropped = Dropped(Arc::clone(&self.dropped));
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            let _dropped = dropped;
            entered.set();
            release.wait().await;
            payloads
                .iter()
                .map(|payload| {
                    key.sign(payload)
                        .map_err(|error| defra_core::Error::RemoteSigning(error.to_string()))
                })
                .collect()
        })
    }
}

/// An export gate that lets every pass through and signals when the export's
/// task ends.
struct Ended(Arc<regolith::sync::Event>);

impl db::backup::ExportGate for Ended {
    fn enter<'gate>(
        &'gate self,
        _: db::backup::ExportStep,
        _: db::index::build_gate::GateWait<'gate>,
    ) -> db::index::build_gate::GateWait<'gate> {
        Box::pin(async {})
    }

    fn ended(&self) {
        self.0.set();
    }
}

/// Dropping the stream while a remote signer has not answered abandons the
/// signing future and ends the export, rather than retaining both until the
/// signer responds (`defra.backup.car.seal`).
#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
fn dropping_an_export_stream_abandons_a_pending_remote_seal() {
    workers::block_on(async {
        let key = crypto::generate_ed25519().unwrap();
        let public = key.public_key();
        let did = public.did().unwrap().to_string();
        let entered = Arc::new(regolith::sync::Event::new());
        let dropped = Arc::new(regolith::sync::Event::new());
        let release = Arc::new(regolith::sync::Event::new());
        let signer = Arc::new(GatedSigner {
            key: key.clone(),
            entered: Arc::clone(&entered),
            dropped: Arc::clone(&dropped),
            release: Arc::clone(&release),
        });
        let config = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: Vec::new(),
            public_key_bytes: public.raw_owned(),
            public_key_hex: hex::encode(public.raw()),
            remote_signer: Some(signer as Arc<dyn defra_core::signing::RemoteSigner>),
            signing_authorization: None,
        };
        let _hold = defra_core::signing::IdentityHold::new(&did, config).unwrap();
        // Unblock a signer still waiting if an assertion unwinds.
        struct Release(Arc<regolith::sync::Event>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.set();
            }
        }
        let _release = Release(Arc::clone(&release));
        let ended = Arc::new(regolith::sync::Event::new());
        let options = DbOptions::new()
            .with_development(true)
            .with_node_identity_did(did)
            .with_backup_export_gate(Arc::new(Ended(Arc::clone(&ended))));
        let (_, database, runner) =
            super::backup_export::node_in("type User { name: String }", options).await;
        add_user(&runner, "Ada").await;

        let mut stream = db::backup::export_backup(&database, db::backup::ExportOptions::default())
            .await
            .unwrap();
        // Drain the pages the export hands over while it is still writing,
        // until the signer is reached.
        loop {
            let page = Box::pin(stream.next());
            let entered_wait = Box::pin(entered.wait());
            match futures::future::select(page, entered_wait).await {
                futures::future::Either::Left((page, _)) => {
                    if page.unwrap().is_none() {
                        panic!("the export ended before reaching the signer");
                    }
                }
                futures::future::Either::Right(((), _)) => break,
            }
        }
        drop(stream);
        workers::timeout(std::time::Duration::from_secs(10), async {
            dropped.wait().await;
            ended.wait().await;
        })
        .await
        .expect("the signing future is dropped and the export ends");
    })
    .unwrap();
}
