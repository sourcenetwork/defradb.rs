//! Encrypting a backup file and sealing its trailer
//! (`defra.backup.car.encrypt`, `defra.backup.car.seal`): a file encrypted to a
//! recipient or a passphrase, the refusals of a key a file does not need or
//! does not match, and the signer the seal names.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, CompactBackup, DamageBackup, ExportBackup, GetNodeIdentity,
    ImportBackup, InspectBackup, NewNode, Request, VerifyBackup,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// An age identity and the recipient it opens, as `age-keygen` writes them.
const RECIPIENT: &str = "age1htyq3wktz602lkqacc0ewly7dcen4tpc36nk2xcc45sctlvka5wqtdmlcp";
const IDENTITY: &str = "AGE-SECRET-KEY-1XZ2YJ5E8HV8L9K5G3NVM7324DLJQUL8X943DZ4Y7EF0Q6L5AQFKQC5T5GX";
/// A second identity, the recipient's stranger.
const OTHER_IDENTITY: &str =
    "AGE-SECRET-KEY-19PYZ7KV5FPZX2AN43JD038V2MTHS7NDHKPWCGDLQEMZ3298ZME2SG5K4QC";

/// A node that signs, so its exports seal their trailers
/// (`defra.backup.car.seal`), and a collection and document on it.
fn a_signing_node() -> Vec<Actions> {
    signing_node(None)
}

fn signing_node(key_type: Option<integration_test::actions::shared::KeyType>) -> Vec<Actions> {
    let mut actions = vec![NewNode {
        enable_signing: true,
        key_type,
        ..Default::default()
    }
    .into()];
    actions.extend(a_collection());
    actions
}

/// A collection and one document of it.
fn a_collection() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            ..Default::default()
        }
        .into(),
    ]
}

fn export(file: &str) -> ExportBackup {
    ExportBackup {
        file: file.into(),
        ..Default::default()
    }
}

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
#[mantra_macros::req_test("defra.backup.car.encrypt.recipients")]
fn an_encrypted_file_verifies_and_imports_with_its_identity() {
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        // The file's first bytes are age's, never the backup's.
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            identity: Some(IDENTITY.into()),
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "encrypted.car".into(),
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn a_passphrase_encrypts_a_file_an_import_opens() {
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "encrypted.car".into(),
            passphrase: Some("correct horse battery staple".into()),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            passphrase: Some("correct horse battery staple".into()),
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "encrypted.car".into(),
            passphrase: Some("correct horse battery staple".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// Where an action runs: the node `node`.
fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_encrypted_files_keys_carry_it_into_a_fresh_node() {
    // A document whose fields are encrypted, exported encrypted with its keys
    // by default, and imported into a node that never held them: the
    // document's fields read back there.
    let mut actions = vec![NewNode {
        common: on("source"),
        ..Default::default()
    }
    .into()];
    actions.extend([
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("source"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            is_doc_encrypted: Some(true),
            common: on("source"),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            common: on("source"),
            ..Default::default()
        }
        .into(),
        NewNode {
            common: on("target"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "encrypted.car".into(),
            identity: Some(IDENTITY.into()),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Ada" }] }),
            common: on("target"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_key_a_file_no_longer_needs_is_refused() {
    // An encrypted file with no key, a plaintext one with a key, and the right
    // file with the wrong one: each refused with its own text, before the file
    // is read.
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            expected_error: Some(
                "the backup is encrypted: give its identity with --identity (--key-identity for \
                 a client backup command) or the FFI identity option, or its passphrase with \
                 --passphrase-file"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "plain.car".into(),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["plain.car".into()],
            identity: Some(IDENTITY.into()),
            expected_error: Some(
                "this backup is not encrypted: an identity or passphrase was given for a file \
                 that has none"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            identity: Some(OTHER_IDENTITY.into()),
            expected_error: Some("the backup's identity does not decrypt it".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// An empty passphrase is refused at encryption, whatever names it
/// (`defra.backup.car.encrypt.passphrase`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn an_empty_passphrase_is_refused_by_an_export() {
    let mut actions = a_collection();
    actions.push(
        ExportBackup {
            file: "empty.car".into(),
            passphrase: Some(String::new()),
            expected_error: Some("the backup passphrase is empty".into()),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

/// A full export names no parent, so an identity for parents is never opened
/// (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_full_export_opens_no_parent_key() {
    let mut actions = a_collection();
    actions.push(
        ExportBackup {
            file: "plain.car".into(),
            identity: Some("AGE-SECRET-KEY-1INVALID".into()),
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

/// An identity given beside a passphrase is the credential read: the
/// passphrase file is not parsed, even when it holds only its newline
/// (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_identity_wins_over_an_empty_passphrase() {
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            identity: Some(IDENTITY.into()),
            passphrase: Some(String::new()),
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "encrypted.car".into(),
            identity: Some(IDENTITY.into()),
            passphrase: Some(String::new()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.passphrase")]
fn a_passphrase_a_file_does_not_open_is_refused() {
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "encrypted.car".into(),
            passphrase: Some("right".into()),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["encrypted.car".into()],
            passphrase: Some("wrong".into()),
            expected_error: Some("the passphrase does not decrypt the backup".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.recipients")]
fn a_malformed_recipient_and_a_double_cipher_are_refused_before_the_export() {
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "refused.car".into(),
            encrypt_to: vec!["not-a-recipient".into()],
            expected_error: Some("invalid age recipient: not-a-recipient".into()),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "refused.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            passphrase: Some("x".into()),
            expected_error: Some(
                "an encrypted backup takes age recipients or a passphrase, not both".into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn an_encrypted_export_carries_its_encryption_keys() {
    // A document whose fields are encrypted: a plaintext export refuses
    // without `--include-keys`, and an encrypted one carries the keys by
    // default (`defra.backup.car.encrypt`).
    let mut actions = vec![AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend([
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            is_doc_encrypted: Some(true),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "encrypted.car".into(),
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn verify_names_the_signer_and_holds_the_file_to_it() {
    verify_signer(a_signing_node());
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal")]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn a_hybrid_backup_verifies_under_the_node_identity() {
    use integration_test::actions::shared::KeyType;

    defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);
    verify_signer(signing_node(Some(KeyType::Ed25519MlDsa65)));
}

fn verify_signer(mut actions: Vec<Actions>) {
    // The node's DID, captured before the export seals it.
    let did = Common {
        capture: captures([("signer", "/identity/DID")]),
        ..Default::default()
    };
    actions.extend([
        GetNodeIdentity {
            expected_data: json!({ "identity": m::nonempty() }),
            common: did,
            ..Default::default()
        }
        .into(),
        export("sealed.car").into(),
        // The signer is the node's, printed for a file that verifies.
        VerifyBackup {
            files: vec!["sealed.car".into()],
            sealed: true,
            expected_data: json!({ "verified": 1, "sealed": [Text::reference("signer")] }),
            ..Default::default()
        }
        .into(),
        // `--signer` holds the file to it: the node's DID is accepted.
        VerifyBackup {
            files: vec!["sealed.car".into()],
            signer: Some(Text::reference("signer")),
            expected_data: json!({ "verified": 1 }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn a_signer_the_file_does_not_name_is_refused() {
    // The node's DID, captured before the export seals it.
    let did = Common {
        capture: captures([("signer", "/identity/DID")]),
        ..Default::default()
    };
    let mut actions = a_signing_node();
    actions.extend([
        GetNodeIdentity {
            expected_data: json!({ "identity": m::nonempty() }),
            common: did,
            ..Default::default()
        }
        .into(),
        export("sealed.car").into(),
        VerifyBackup {
            files: vec!["sealed.car".into()],
            signer: Some("did:key:z6Mkm9gM7D2F5cJ8rP3tV6wX1yZ4aB7cE2fH9kL3nQ5sU8vW".into()),
            // The whole refusal: a signer the file does not name.
            expected_error: Some(Text::concat([
                "backup trailer seal is signed by ".into(),
                Text::reference("signer"),
                ", not by did:key:z6Mkm9gM7D2F5cJ8rP3tV6wX1yZ4aB7cE2fH9kL3nQ5sU8vW".into(),
            ])),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn inspect_names_the_signer_and_an_unsealed_file_has_none() {
    // The node's DID, captured before the export seals it.
    let did = Common {
        capture: captures([("signer", "/identity/DID")]),
        ..Default::default()
    };
    let mut actions = a_signing_node();
    actions.extend([
        GetNodeIdentity {
            expected_data: json!({ "identity": m::nonempty() }),
            common: did,
            ..Default::default()
        }
        .into(),
        export("sealed.car").into(),
        InspectBackup {
            file: "sealed.car".into(),
            signer: true,
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
                "sealedBy": Text::reference("signer"),
            }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);

    // A node with no identity writes no seal, and inspect says so.
    let mut actions = vec![NewNode {
        without_node_identity: true,
        ..Default::default()
    }
    .into()];
    actions.extend(a_collection());
    actions.extend([
        export("unsealed.car").into(),
        InspectBackup {
            file: "unsealed.car".into(),
            signer: true,
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
                "sealedBy": null,
            }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn verify_reports_an_unsealed_file_and_a_signer_needs_one() {
    // A node with no identity writes no seal, and its file verifies: reported
    // unsealed, and refused when a signer is named.
    let mut actions = vec![NewNode {
        without_node_identity: true,
        ..Default::default()
    }
    .into()];
    actions.extend(a_collection());
    actions.extend([
        export("unsealed.car").into(),
        VerifyBackup {
            files: vec!["unsealed.car".into()],
            sealed: true,
            expected_data: json!({ "verified": 1, "sealed": [null] }),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["unsealed.car".into()],
            signer: Some("did:key:z6Mkm9gM7D2F5cJ8rP3tV6wX1yZ4aB7cE2fH9kL3nQ5sU8vW".into()),
            expected_error: Some("is not sealed, and --signer names".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.seal.verify")]
fn a_tampered_seal_fails_verify_and_the_import() {
    // A signed file whose trailer seal's signature is one bit off: the blocks
    // are the node's own and the claims cover them, so only the seal fails,
    // and both surfaces that check it refuse, naming the signer
    // (`defra.backup.car.seal.verify`).
    let did = Common {
        capture: captures([("signer", "/identity/DID")]),
        ..Default::default()
    };
    let mut actions = vec![NewNode {
        enable_signing: true,
        ..Default::default()
    }
    .into()];
    actions.extend(a_collection());
    actions.extend([
        GetNodeIdentity {
            expected_data: json!({ "identity": m::nonempty() }),
            common: did,
            ..Default::default()
        }
        .into(),
        export("sealed.car").into(),
        DamageBackup {
            file: "sealed.car".into(),
            into: "tampered.car".into(),
            tamper_seal: true,
            ..Default::default()
        }
        .into(),
        // The whole refusal, as the seal's own: signed by the node, and the
        // signature over these claims does not verify.
        VerifyBackup {
            files: vec!["tampered.car".into()],
            sealed: true,
            expected_error: Some(Text::concat([
                "backup trailer seal does not verify: signed by ".into(),
                Text::reference("signer"),
            ])),
            ..Default::default()
        }
        .into(),
        // An import refuses the same file for the same reason, before it takes
        // its first block.
        NewNode {
            common: on("target"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "tampered.car".into(),
            expected_error: Some(Text::concat([
                "backup trailer seal does not verify: signed by ".into(),
                Text::reference("signer"),
            ])),
            common: on("target"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn compact_refuses_a_chain_holding_a_key_without_asking_for_one() {
    // A compaction's output is plaintext, so a chain holding an encryption
    // block is refused unless the caller asks for keys
    // (`defra.backup.car.compact`): the run that does not ask names the
    // refusal, and the one that does writes the file.
    let mut actions = vec![AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend([
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            is_doc_encrypted: Some(true),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "encrypted.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        CompactBackup {
            files: vec!["encrypted.car".into()],
            file: "refused.car".into(),
            identity: Some(IDENTITY.into()),
            expected_error: Some(
                "the backup would hold plaintext encryption keys: export with --include-keys to \
                 allow it"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        CompactBackup {
            files: vec!["encrypted.car".into()],
            file: "compacted.car".into(),
            identity: Some(IDENTITY.into()),
            include_keys: true,
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn a_chain_may_mix_encrypted_and_plaintext_files() {
    // A full backup plaintext, its incremental encrypted: the chain verifies,
    // imports and compacts, the plaintext member read with the key its
    // sibling needs.
    let mut actions = a_collection();
    actions.extend([
        export("first.car").into(),
        ExportBackup {
            file: "second.car".into(),
            parents: vec!["first.car".into()],
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["first.car".into(), "second.car".into()],
            chain: true,
            identity: Some(IDENTITY.into()),
            expected_data: json!({ "verified": 2 }),
            ..Default::default()
        }
        .into(),
        // A node that never held these documents takes the chain's files,
        // each read with the key its sibling needs, and reads them back.
        NewNode {
            common: on("target"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            files: vec!["first.car".into(), "second.car".into()],
            identity: Some(IDENTITY.into()),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Ada" }] }),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        CompactBackup {
            files: vec!["first.car".into(), "second.car".into()],
            file: "compacted.car".into(),
            identity: Some(IDENTITY.into()),
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn compact_reads_an_encrypted_chain() {
    // A full backup and its incremental, both encrypted to the same
    // recipient: compacted with the identity that opens them, into a file
    // with no node to seal it.
    let mut actions = a_collection();
    actions.extend([
        ExportBackup {
            file: "first.car".into(),
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "second.car".into(),
            parents: vec!["first.car".into()],
            encrypt_to: vec![RECIPIENT.into()],
            identity: Some(IDENTITY.into()),
            ..Default::default()
        }
        .into(),
        CompactBackup {
            files: vec!["first.car".into(), "second.car".into()],
            file: "compacted.car".into(),
            identity: Some(IDENTITY.into()),
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
        VerifyBackup {
            files: vec!["compacted.car".into()],
            sealed: true,
            expected_data: json!({ "verified": 1, "sealed": [null] }),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}
