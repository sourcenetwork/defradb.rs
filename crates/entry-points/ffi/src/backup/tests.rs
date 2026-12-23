//! Exporting some collections, importing a backup, and who may do either.

use std::ptr;

use super::{backup_export_with, defra_backup_export, defra_backup_import};
use crate::identities::{defra_identity_free, defra_identity_new};
use crate::test_support::{
    add_collection, backup_collections, close, cstr, development_node, development_options, err,
    node, node_with, ok, ok_json, query, query_as,
};
use crate::types::NodeInitOptions;

/// A file in a fresh temporary directory holding `content`.
fn file_with(content: &str) -> (tempfile::TempDir, std::ffi::CString) {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.json");
    std::fs::write(&file, content).unwrap();
    let path = cstr(&file.to_string_lossy());
    (directory, path)
}

#[test]
fn an_export_of_named_collections_holds_only_those() {
    let node = development_node();
    add_collection(
        node,
        "type User { name: String } type Address { city: String }",
    );
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    query(
        node,
        r#"mutation { add_Address(input: {city: "NYC"}) { _docID } }"#,
    );

    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());
    let collections = cstr("Address");
    ok(unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            collections.as_ptr(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });

    assert_eq!(backup_collections(&file), [("Address".to_string(), 1)]);
    assert!(
        !directory.path().join("backup.car.temp").exists(),
        "the temporary file is renamed"
    );
    close(node);
}

/// A backup exported from one node imports into another, and its documents
/// read back there.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_export_imports_into_another_node() {
    let source = development_node();
    add_collection(source, "type User { name: String }");
    query(
        source,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());
    ok(unsafe {
        defra_backup_export(
            source,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    let exported = query(source, "{ User { _docID name } }")["data"]["User"].clone();
    close(source);

    let target = development_node();
    ok(unsafe { defra_backup_import(target, path.as_ptr(), ptr::null(), ptr::null(), 0) });
    assert_eq!(
        query(target, "{ User { _docID name } }")["data"]["User"],
        exported
    );
    close(target);
}

#[test]
fn an_import_refuses_a_missing_file() {
    let node = development_node();
    let path = cstr("/nonexistent/path/file.car");
    let error =
        err(unsafe { defra_backup_import(node, path.as_ptr(), ptr::null(), ptr::null(), 0) });
    assert!(error.contains("failed to open file"), "{error}");
    close(node);
}

/// A JSON backup is not a block backup: it is refused, and nothing of it is
/// written.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.not_a_backup")]
fn an_import_refuses_a_json_backup() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    let (_directory, path) = file_with(r#"{"User": [{"_docID": "bae-1", "name": "x"}]}"#);
    assert_eq!(
        err(unsafe { defra_backup_import(node, path.as_ptr(), ptr::null(), ptr::null(), 0,) }),
        "the file is a JSON backup, which this version no longer imports: convert a Go DefraDB \
         node's store with `defradb-convert <go-root> -o <file.car>` and import the backup it \
         writes"
    );
    assert_eq!(
        query(node, "{ User { name } }")["data"]["User"],
        serde_json::json!([])
    );
    let (_foreign_directory, foreign) = file_with("not a DefraDB backup");
    assert_eq!(
        err(unsafe { defra_backup_import(node, foreign.as_ptr(), ptr::null(), ptr::null(), 0,) }),
        "the file is not a DefraDB backup"
    );
    assert_eq!(
        query(node, "{ User { name } }")["data"]["User"],
        serde_json::json!([])
    );
    close(node);
}

#[test]
fn backup_refuses_a_transaction_handle() {
    let node = node();
    let txn = crate::txn::defra_transaction_create(node, 0);
    assert_eq!(txn.status, 0);
    let (_directory, path) = file_with("{}");
    err(unsafe { defra_backup_import(txn.txn_ptr, path.as_ptr(), ptr::null(), ptr::null(), 0) });
    err(unsafe {
        defra_backup_export(
            txn.txn_ptr,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    crate::txn::defra_transaction_discard(txn.txn_ptr);
    close(node);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn node_access_control_refuses_an_export_or_import_to_a_stranger() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, stranger) = (identity(), identity());
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    let sdl = cstr("type User { name: String }");
    ok_json(unsafe { crate::collection::defra_collection_add(node, sdl.as_ptr(), owner) });
    query_as(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
        owner,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());

    let export_as = |caller| unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            caller,
        )
    };
    assert_eq!(
        err(export_as(stranger)),
        "not authorized to perform operation. Permission: backup-export"
    );
    assert!(!file.exists(), "a refused export writes no file");

    ok(export_as(owner));
    assert_eq!(backup_collections(&file), [("User".to_string(), 1)]);

    let import_as = |caller| unsafe {
        defra_backup_import(node, path.as_ptr(), ptr::null(), ptr::null(), caller)
    };
    assert_eq!(
        err(import_as(stranger)),
        "not authorized to perform operation. Permission: backup-import"
    );
    ok(import_as(owner));

    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

/// A caller without `backup-import` is refused before its file is opened: a
/// path that does not exist is not told to one, so whether a file is there
/// is no more read than its contents.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_stranger_is_refused_before_a_missing_file_is_opened() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, stranger) = (identity(), identity());
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    let missing = cstr("/nonexistent/backup.car");
    assert_eq!(
        err(unsafe {
            defra_backup_import(node, missing.as_ptr(), ptr::null(), ptr::null(), stranger)
        }),
        "not authorized to perform operation. Permission: backup-import"
    );
    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

/// The FFI import names the environment's identity only when the caller names
/// none (`defra.backup.car.encrypt.keys`), a test's environment standing in for
/// the process's.
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn the_import_keys_take_the_environment_only_when_no_key_is_named() {
    struct Named(Option<&'static str>);
    impl db::backup::KeyEnvironment for Named {
        fn passphrase(&self) -> db::Result<Option<String>> {
            Ok(None)
        }

        fn identity(&self) -> Option<std::path::PathBuf> {
            self.0.map(std::path::PathBuf::from)
        }
    }
    let none = super::import::identities_for("", "", &Named(None)).unwrap();
    assert!(none.is_none(), "nothing named, no environment: no keys");
    let from_env = super::import::identities_for("", "", &Named(Some("/nonexistent/identity.txt")))
        .unwrap()
        .expect("the environment names an identity");
    assert!(
        matches!(
            db::backup::choose(b"not an age file", Some(from_env.clone())).unwrap(),
            db::backup::Reading::Plaintext
        ),
        "a plaintext backup opens no environment identity"
    );
    let error = db::backup::decrypt_all(&from_env, db::backup::AGE_MAGIC).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("failed to read the identity file /nonexistent/identity.txt: "),
        "the environment's identity is read when an encrypted backup opens: {error}"
    );
    let named = super::import::identities_for("/nonexistent/caller.txt", "", &Named(None));
    assert!(named.is_err(), "the caller's identity is read");
}

/// An import reads its key before it takes the import's turn: a caller whose
/// identity file cannot be read is refused for that, with no import started
/// and the backup file never opened (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_import_reads_its_key_before_it_starts_importing() {
    let node = development_node();
    let missing_file = cstr("/nonexistent/backup.car");
    let missing_key = cstr("/nonexistent/identity.txt");
    let error = err(unsafe {
        defra_backup_import(
            node,
            missing_file.as_ptr(),
            missing_key.as_ptr(),
            ptr::null(),
            0,
        )
    });
    assert!(
        error.starts_with("failed to read the identity file /nonexistent/identity.txt: "),
        "the key is read before the import, so the file is never opened: {error}"
    );
    close(node);
}

/// A caller without `backup-export` or `backup-import` never has a key file it
/// names opened: the permission is decided first, so an identity file that
/// does not exist is not looked for (`defra.backup.car.access`).
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_stranger_is_refused_before_a_key_file_is_opened() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, stranger) = (identity(), identity());
    let node = node_with(NodeInitOptions {
        identity_ptr: owner,
        enable_node_acp: 1,
        ..development_options()
    });
    let directory = tempfile::tempdir().unwrap();
    let backup = directory.path().join("backup.car");
    let path = cstr(&backup.to_string_lossy());
    let parent = cstr(&directory.path().join("parent.car").to_string_lossy());
    let missing = cstr("/nonexistent/identity.txt");
    assert_eq!(
        err(unsafe {
            defra_backup_import(node, path.as_ptr(), missing.as_ptr(), ptr::null(), stranger)
        }),
        "not authorized to perform operation. Permission: backup-import"
    );
    assert_eq!(
        err(unsafe {
            defra_backup_export(
                node,
                path.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                parent.as_ptr(),
                ptr::null(),
                ptr::null(),
                missing.as_ptr(),
                stranger,
            )
        }),
        "not authorized to perform operation. Permission: backup-export"
    );
    assert!(!backup.exists(), "a refused export writes no file");
    close(node);
    defra_identity_free(owner);
    defra_identity_free(stranger);
}

/// An empty format is a block backup, as is `car` in any case; any other is
/// refused before a file is written, as HTTP refuses it.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_export_reads_an_empty_format_as_car_and_refuses_json() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    let directory = tempfile::tempdir().unwrap();
    let export_as = |name: &str, format: &str| {
        let file = directory.path().join(name);
        let path = cstr(&file.to_string_lossy());
        let format = cstr(format);
        let result = unsafe {
            defra_backup_export(
                node,
                path.as_ptr(),
                ptr::null(),
                format.as_ptr(),
                0,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
            )
        };
        (file, result)
    };
    for (name, format) in [("empty.car", ""), ("car.car", "car"), ("upper.car", "CAR")] {
        let (file, result) = export_as(name, format);
        ok(result);
        assert!(file.exists(), "{format:?}");
    }
    let (file, result) = export_as("json.json", "json");
    assert_eq!(err(result), "unsupported export format: json");
    assert!(!file.exists());
    close(node);
}

/// A node with its store on disk backs it up into the backup directory its
/// `backup_dir` option names, lists and purges those backups; a node with no
/// backup directory, and one with its store in memory, refuse.
#[test]
#[mantra_macros::req_test("defra.backup.store.create")]
#[mantra_macros::req_test("defra.backup.store.memory")]
fn a_node_backs_its_store_up_into_its_backup_directory() {
    use super::{defra_store_backup_create, defra_store_backup_list, defra_store_backup_purge};

    let root = tempfile::tempdir().unwrap();
    let data = cstr(&root.path().join("data").to_string_lossy());
    let backups = cstr(&root.path().join("backups").to_string_lossy());
    let node = node_with(NodeInitOptions {
        db_path: data.as_ptr(),
        backup_dir: backups.as_ptr(),
        ..development_options()
    });
    add_collection(node, "type User { name: String }");
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    assert_eq!(
        ok_json(defra_store_backup_create(node, 0))["id"],
        serde_json::json!(1)
    );
    assert_eq!(
        ok_json(defra_store_backup_create(node, 0))["id"],
        serde_json::json!(2)
    );
    ok(defra_store_backup_purge(node, 1, 0));
    let listed = ok_json(defra_store_backup_list(node, 0));
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], serde_json::json!(2));
    close(node);

    let undirected = node_with(NodeInitOptions {
        db_path: data.as_ptr(),
        ..development_options()
    });
    assert_eq!(
        err(defra_store_backup_create(undirected, 0)),
        "store backups need a backup directory, and this node was started without one"
    );
    close(undirected);

    let memory = node_with(NodeInitOptions {
        backup_dir: backups.as_ptr(),
        ..development_options()
    });
    assert_eq!(
        err(defra_store_backup_list(memory, 0)),
        "store backups need a store on disk, and this node keeps its store in memory"
    );
    close(memory);
}

/// An age identity and the recipient it opens, as `age-keygen` writes them.
const RECIPIENT: &str = "age1htyq3wktz602lkqacc0ewly7dcen4tpc36nk2xcc45sctlvka5wqtdmlcp";
const SECRET: &str = "AGE-SECRET-KEY-1XZ2YJ5E8HV8L9K5G3NVM7324DLJQUL8X943DZ4Y7EF0Q6L5AQFKQC5T5GX";

/// A file holding `text` in `directory`.
fn text_file(directory: &tempfile::TempDir, name: &str, text: &str) -> std::ffi::CString {
    let file = directory.path().join(name);
    std::fs::write(&file, text).unwrap();
    cstr(&file.to_string_lossy())
}

/// An export encrypts to the recipients it names, and the identity the caller
/// names opens the result: a full export opens no key file, so an unavailable
/// identity is not looked for (`defra.backup.car.encrypt.keys`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_export_encrypts_and_an_import_reads_its_identity() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("encrypted.car");
    let path = cstr(&file.to_string_lossy());
    let recipient = cstr(RECIPIENT);
    // An environment naming both keys: a full export opens neither. The keys
    // are prepared through a test's own environment, and the recipient is the
    // cipher.
    struct Broken;
    impl db::backup::KeyEnvironment for Broken {
        fn passphrase(&self) -> db::Result<Option<String>> {
            Ok(Some("from the table".to_owned()))
        }

        fn identity(&self) -> Option<std::path::PathBuf> {
            Some("/nonexistent/identity.txt".into())
        }
    }
    let (key, parents) =
        super::export::prepare_keys_with("", "", RECIPIENT, false, &Broken).unwrap();
    assert!(key.is_some(), "the recipient is the cipher");
    assert!(parents.is_none(), "a full export opens no key");
    let missing = cstr("/nonexistent/identity.txt");
    ok(unsafe {
        backup_export_with(
            node,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            recipient.as_ptr(),
            ptr::null(),
            missing.as_ptr(),
            0,
            &Broken,
        )
    });
    let bytes = std::fs::read(&file).unwrap();
    assert!(
        bytes.starts_with(db::backup::AGE_MAGIC),
        "the export is encrypted"
    );

    // The identity the caller names opens it, and the file verifies once
    // decrypted.
    let identity = text_file(&directory, "identity.txt", SECRET);
    let target = development_node();
    ok(unsafe { defra_backup_import(target, path.as_ptr(), identity.as_ptr(), ptr::null(), 0) });
    let users = query(target, r#"{ User { name } }"#);
    assert_eq!(users["data"]["User"][0]["name"], serde_json::json!("Alice"));
    close(target);
    close(node);
}

/// An encrypted file read with no key names the refusal it needs before the
/// file is opened, and its text says which options name the age key: a
/// client backup command's is `--key-identity`, the FFI's an option.
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt")]
fn an_export_with_no_key_is_refused_naming_the_identity_option() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("encrypted.car");
    let path = cstr(&file.to_string_lossy());
    let recipient = cstr(RECIPIENT);
    ok(unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            recipient.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    let target = development_node();
    let error =
        err(unsafe { defra_backup_import(target, path.as_ptr(), ptr::null(), ptr::null(), 0) });
    assert_eq!(
        error,
        "the backup is encrypted: give its identity with --identity (--key-identity for a \
         client backup command) or the FFI identity option, or its passphrase with \
         --passphrase-file"
    );
    close(target);
    close(node);
}

/// An encrypted export and import run on the node's own pool, not the process
/// default: another node closing can take the default pool down, and the node's
/// backup must not depend on it. A child process keeps the process default
/// changes to this test.
#[test]
fn an_encrypted_export_runs_on_the_nodes_pool_when_the_process_default_is_down() {
    const CHILD: &str = "DEFRA_FFI_BACKUP_POOL_CHILD";
    const NAME: &str = "backup::tests::an_encrypted_export_runs_on_the_nodes_pool_when_the_process_default_is_down";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([NAME, "--exact", "--test-threads=1"])
            .env(CHILD, "1")
            .output()
            .expect("the child run starts");
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }

    // Start the process-default pool, then let an unrelated pool hold the
    // default slot while both nodes start with pools of their own.
    let process_default = workers::default_pool().expect("the process default starts");
    let unrelated =
        workers::Pool::start(workers::Config::unplaced(1)).expect("the unrelated pool starts");
    assert!(
        unrelated.make_default(),
        "the unrelated pool becomes the process default"
    );
    let source = development_node();
    add_collection(source, "type User { name: String }");
    query(
        source,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    let target = development_node();
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("encrypted.car");
    let path = cstr(&file.to_string_lossy());
    let recipient = cstr(RECIPIENT);
    let identity = text_file(&directory, "identity.txt", SECRET);

    // Both pools the process default could answer with are now down; the
    // nodes' own pools are still running.
    process_default
        .shutdown_blocking()
        .expect("the process default stops");
    unrelated
        .shutdown_blocking()
        .expect("the unrelated pool stops");

    ok(unsafe {
        defra_backup_export(
            source,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            recipient.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    ok(unsafe { defra_backup_import(target, path.as_ptr(), identity.as_ptr(), ptr::null(), 0) });
    let users = query(target, r#"{ User { name } }"#);
    assert_eq!(users["data"]["User"][0]["name"], serde_json::json!("Alice"));

    // An incremental export decrypts its parent and encrypts its own output on
    // the node's pool too: both default pools are still down.
    query(
        source,
        r#"mutation { add_User(input: {name: "Bob"}) { _docID } }"#,
    );
    let incremental = directory.path().join("incremental.car");
    let incremental_path = cstr(&incremental.to_string_lossy());
    ok(unsafe {
        defra_backup_export(
            source,
            incremental_path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            path.as_ptr(),
            recipient.as_ptr(),
            ptr::null(),
            identity.as_ptr(),
            0,
        )
    });
    ok(unsafe {
        defra_backup_import(
            target,
            incremental_path.as_ptr(),
            identity.as_ptr(),
            ptr::null(),
            0,
        )
    });
    let users = query(target, r#"{ User { name } }"#);
    let names: Vec<&str> = users["data"]["User"]
        .as_array()
        .expect("users as an array")
        .iter()
        .map(|user| user["name"].as_str().expect("a user name"))
        .collect();
    assert_eq!(names.len(), 2, "{users}");
    assert!(
        names.contains(&"Alice") && names.contains(&"Bob"),
        "{users}"
    );
    close(target);
    close(source);
}

/// A second identity, the recipient's stranger.
const OTHER_SECRET: &str =
    "AGE-SECRET-KEY-19PYZ7KV5FPZX2AN43JD038V2MTHS7NDHKPWCGDLQEMZ3298ZME2SG5K4QC";

/// An environment naming no key, so tests do not read the process's own.
struct NoEnvironment;

impl db::backup::KeyEnvironment for NoEnvironment {
    fn passphrase(&self) -> db::Result<Option<String>> {
        Ok(None)
    }

    fn identity(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// The systemstore keys of `node` under `prefix`.
fn system_keys(node: usize, prefix: &[u8]) -> Vec<Vec<u8>> {
    use storage::corekv::Iterator as _;
    let database = crate::state::NODES
        .get(node, |state| state.database.clone())
        .expect("a node handle");
    workers::block_on(async {
        let txn = database.new_txn(true).await.unwrap();
        let mut iterator = txn
            .systemstore()
            .unwrap()
            .iterator(storage::corekv::IterOptions::new().with_prefix(prefix.to_vec()))
            .await
            .unwrap();
        let mut keys = Vec::new();
        while let Some(pair) = iterator.next().await.unwrap() {
            keys.push(pair.key);
        }
        let _ = txn.discard();
        keys
    })
    .unwrap()
}

/// A deterministic alphanumeric name of `len` bytes that does not compress to
/// nothing, so a backup of two of them has more than one plaintext piece.
fn varied(tag: &str, len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = (tag.bytes().fold(0xcbf29ce484222325_u64, |mut hash, byte| {
        hash ^= u64::from(byte);
        hash.wrapping_mul(0x100000001b3)
    })) as u32;
    let mut value = String::with_capacity(len);
    value.push_str(tag);
    while value.len() < len {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        value.push(ALPHABET[(state >> 16) as usize % ALPHABET.len()] as char);
    }
    value
}

/// An import with a readable identity that does not open the archive is
/// refused before the import turn is written (`defra.backup.car.encrypt`).
#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn an_import_with_a_wrong_identity_writes_no_import_turn() {
    let node = development_node();
    add_collection(node, "type User { name: String }");
    query(
        node,
        r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
    );
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("encrypted.car");
    let path = cstr(&file.to_string_lossy());
    let recipient = cstr(RECIPIENT);
    ok(unsafe {
        defra_backup_export(
            node,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            recipient.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    let wrong = text_file(&directory, "wrong.txt", OTHER_SECRET);
    let target = development_node();
    let error = err(unsafe {
        super::import::backup_import_with(
            target,
            path.as_ptr(),
            wrong.as_ptr(),
            ptr::null(),
            0,
            &NoEnvironment,
        )
    });
    assert_eq!(error, "the backup's identity does not decrypt it");
    assert!(
        system_keys(target, b"/backup/").is_empty(),
        "a wrong key wrote to the store"
    );
    close(target);
    close(node);
}

/// A decryption failure after complete documents settles them and returns
/// the decryption error without recording the archive
/// (`defra.backup.car.import.batched`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
fn an_encrypted_import_that_fails_midstream_settles_completed_documents() {
    let source = development_node();
    add_collection(source, "type User { name: String }");
    query(
        source,
        r#"mutation { add_User(input: {name: "first"}) { _docID } }"#,
    );
    let tags = [
        "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
    ];
    for tag in tags {
        let name = varied(tag, 700_000);
        let added = query(
            source,
            &format!(r#"mutation {{ add_User(input: {{name: "{name}"}}) {{ _docID }} }}"#),
        );
        assert!(
            added["data"]["add_User"].is_array(),
            "the source write failed: {added}"
        );
    }
    let directory = tempfile::tempdir().unwrap();
    let intact = directory.path().join("intact.car");
    let path = cstr(&intact.to_string_lossy());
    let recipient = cstr(RECIPIENT);
    ok(unsafe {
        defra_backup_export(
            source,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            recipient.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    close(source);
    let mut cut_bytes = std::fs::read(&intact).unwrap();
    cut_bytes.truncate(cut_bytes.len() - 64);
    let cut = directory.path().join("cut.car");
    std::fs::write(&cut, &cut_bytes).unwrap();
    let cut_path = cstr(&cut.to_string_lossy());
    let identity = text_file(&directory, "identity.txt", SECRET);

    let target = development_node();
    let error = err(unsafe {
        super::import::backup_import_with(
            target,
            cut_path.as_ptr(),
            identity.as_ptr(),
            ptr::null(),
            0,
            &NoEnvironment,
        )
    });
    assert_eq!(error, "the encrypted backup is truncated");
    let restored_query = query(target, "{ User { _docID } }");
    let restored = restored_query["data"]["User"]
        .as_array()
        .unwrap_or_else(|| panic!("the restored query failed: {restored_query}"))
        .len();
    assert!(
        (1..9).contains(&restored),
        "the completed documents were not settled: {restored}"
    );
    assert!(
        system_keys(target, b"/backup/imported/").is_empty(),
        "a failed encrypted import recorded the archive"
    );
    // The archive was not recorded, so importing the intact file finishes it.
    ok(unsafe {
        super::import::backup_import_with(
            target,
            path.as_ptr(),
            identity.as_ptr(),
            ptr::null(),
            0,
            &NoEnvironment,
        )
    });
    assert_eq!(
        query(target, "{ User { _docID } }")["data"]["User"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
    close(target);
}

/// The document policy of [`an_import_reports_a_relationship_it_skips`].
const VIEWER_POLICY: &str = r#"
name: Viewer Policy
resources:
  - name: users
    relations:
      - name: viewer
      - name: editor
      - name: remover
    permissions:
      - name: read
        expr: viewer
      - name: update
        expr: editor
      - name: delete
        expr: remover
"#;

/// An import answers the relationships it skips as its value, the JSON HTTP
/// answers: a viewer granted on the exporting node, on a document the node
/// already held under the same owner, is skipped and the reader still reads
/// nothing there, while the owner it holds as it stands is accepted.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_reports_a_relationship_it_skips() {
    let identity = || {
        let result = unsafe { defra_identity_new(ptr::null()) };
        assert_eq!(result.status, 0);
        result.identity_ptr
    };
    let (owner, reader) = (identity(), identity());
    // The same policy, collection and document on each node: one exports,
    // the other already holds the document before it imports.
    let populated = |node| {
        let policy = cstr(VIEWER_POLICY);
        let added =
            ok_json(unsafe { crate::acp::defra_acp_dac_policy_add(node, owner, policy.as_ptr()) });
        let policy_id = added["PolicyID"].as_str().unwrap().to_string();
        let sdl = cstr(&format!(
            r#"type User @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
        ));
        ok(unsafe { crate::collection::defra_collection_add(node, sdl.as_ptr(), owner) });
        let created = query_as(
            node,
            r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#,
            owner,
        );
        let doc_id = created["data"]["add_User"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        (policy_id, doc_id)
    };
    let reader_did = ok(crate::identities::defra_identity_did(reader));

    let source = development_node();
    let (policy_id, doc_id) = populated(source);
    let (collection, doc, relation, actor) = (
        cstr("User"),
        cstr(&doc_id),
        cstr("viewer"),
        cstr(&reader_did),
    );
    ok(unsafe {
        crate::acp::defra_acp_dac_relationship_add(
            source,
            owner,
            collection.as_ptr(),
            doc.as_ptr(),
            relation.as_ptr(),
            actor.as_ptr(),
        )
    });
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("backup.car");
    let path = cstr(&file.to_string_lossy());
    ok(unsafe {
        defra_backup_export(
            source,
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    close(source);

    let target = development_node();
    assert_eq!(populated(target), (policy_id.clone(), doc_id.clone()));
    assert_eq!(
        ok_json(unsafe { defra_backup_import(target, path.as_ptr(), ptr::null(), ptr::null(), 0) }),
        serde_json::json!({
            "skipped": 1,
            "skippedRelationships": [{
                "policy": policy_id,
                "resource": "users",
                "object": doc_id,
                "relation": "viewer",
                "subject": reader_did,
            }],
        })
    );
    assert_eq!(
        query_as(target, "{ User { name } }", reader)["data"]["User"],
        serde_json::json!([])
    );
    assert_eq!(
        query_as(target, "{ User { name } }", owner)["data"]["User"],
        serde_json::json!([{"name": "Alice"}])
    );
    close(target);
    defra_identity_free(owner);
    defra_identity_free(reader);
}
