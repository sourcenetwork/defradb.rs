//! A backup restored into the store on this machine with no node running
//! (`defra.backup.car.import.local_file`): `defradb backup import --local`
//! into a fresh store, against a running node's store, into a store whose
//! NAC decides who may import, and again after a cut-short run.

use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;

use defra_node::Node;
use integration_test::actions::DamageBackup;
use integration_test::nodes::{NodeSpec, TestNode};
use integration_test::scenario::identity;
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::*;

const LIBRARY: &str = "type User { name: String age: Int } type Book { title: String }";

/// What a store holds, read as an import gives it back: document IDs,
/// values and commit CIDs.
const QUERY: &str = r#"{
    User { _docID name age _version { cid } }
    Book { _docID title }
}"#;

/// The text a store a running node holds answers the command with.
const IN_USE: &str = "is in use: stop the node on it before importing a backup into it";

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportRoundTrip;

impl Action for LocalImportRoundTrip {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let source = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let backup = state.backups.path("", false).unwrap();

        // The library on a node whose store is on disk, exported while it
        // runs; the same store the command is refused on.
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&source));
        let original = TestNode::start(ClientType::InProcess, spec);
        let node = original.node.as_ref().expect("an in-process node");
        let expected = state.block_on(async {
            node.add_collection(LIBRARY).await.unwrap();
            let ada = add(node, "User", json!({ "name": "Ada", "age": 36 })).await;
            add(node, "User", json!({ "name": "Grace" })).await;
            let linus = add(node, "User", json!({ "name": "Linus" })).await;
            add(node, "Book", json!({ "title": "Notes" })).await;
            query(
                node,
                &format!(
                    r#"mutation {{ update_User(docID: "{ada}", input: {{age: 37}}) {{ _docID }} }}"#
                ),
            )
            .await;
            query(
                node,
                &format!(r#"mutation {{ delete_User(docID: "{linus}") {{ _docID }} }}"#),
            )
            .await;
            let mut stream = node
                .anonymous()
                .export_backup(db::backup::ExportOptions::default())
                .await
                .unwrap();
            let mut file = std::fs::File::create(&backup).unwrap();
            while let Some(chunk) = stream.next().await.unwrap() {
                std::io::Write::write_all(&mut file, &chunk).unwrap();
            }
            contents(node).await
        });

        // A store this node keeps in memory has no file to import into.
        let memory = tempfile::tempdir_in(root.path()).unwrap();
        std::fs::write(
            memory.path().join("config.yaml"),
            "datastore:\n  store: memory\n",
        )
        .unwrap();
        let in_memory = run_in_root(
            memory.path(),
            &backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(!in_memory.status.success(), "a memory store imported");
        assert!(
            String::from_utf8_lossy(&in_memory.stderr).contains(
                "a local import needs a store on disk, and this node keeps its store in memory"
            ),
            "{}",
            String::from_utf8_lossy(&in_memory.stderr)
        );

        // A file that is not a backup, in the name of the one that is: an
        // import that read it before deciding the store would refuse it for
        // its contents, so the store's own refusal is what the run answers.
        let not_a_backup = backup.with_extension("not-a-backup");
        std::fs::write(&not_a_backup, b"not a backup").unwrap();
        let refused = local_import(
            source.path(),
            &not_a_backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(
            !refused.status.success(),
            "a running node's store was imported into"
        );
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(IN_USE),
            "a locked store was decided after the file: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        state.block_on(original.stop());
        drop(original);

        // A store on the same machine, with nothing running on it: the import
        // is refused outside development mode, and gives the store back
        // exactly.
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let not_development = local_import(destination.path(), &backup, &ImportRun::default());
        assert!(
            !not_development.status.success(),
            "a store without development mode imported"
        );
        assert!(
            String::from_utf8_lossy(&not_development.stderr)
                .contains("operation not permitted whilst development mode is disabled"),
            "{}",
            String::from_utf8_lossy(&not_development.stderr)
        );
        // Refused before the import wrote anything, though the store was
        // opened and so migrated.
        assert!(
            collections(state, destination.path()).is_empty(),
            "a refused import wrote to the store"
        );

        // The permission is decided before a key file is opened: the same
        // store, refused for development mode, answers that rather than the
        // passphrase file's absence (`defra.backup.car.access`).
        let missing_key = local_import(
            destination.path(),
            &backup,
            &ImportRun {
                passphrase_file: Some(Path::new("/nonexistent/passphrase.txt")),
                ..Default::default()
            },
        );
        assert!(
            !missing_key.status.success(),
            "a store without development mode imported"
        );
        let stderr = String::from_utf8_lossy(&missing_key.stderr);
        assert!(
            stderr.contains("operation not permitted whilst development mode is disabled"),
            "the permission is decided before the key file is opened: {stderr}"
        );
        assert!(
            !stderr.contains("failed to read the passphrase file"),
            "a refused import opened the key file: {stderr}"
        );
        let imported = local_import(
            destination.path(),
            &backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(
            imported.status.success(),
            "{}",
            String::from_utf8_lossy(&imported.stderr)
        );
        assert_eq!(read(state, destination.path(), None, None), expected);

        // A store sealed at rest imports only with the key its keyring holds,
        // which the command reads and never creates; the store it writes is
        // sealed under that key.
        let sealed = tempfile::tempdir_in(root.path()).unwrap();
        let sealed_root = tempfile::tempdir_in(root.path()).unwrap();
        let sealed_config = format!(
            "datastore:\n  path: {}\n  at_rest_encryption: true\nacp:\n  document_type: local\n",
            sealed.path().display()
        );
        std::fs::write(sealed_root.path().join("config.yaml"), &sealed_config).unwrap();
        let keyless = run_in_root(
            sealed_root.path(),
            &backup,
            &ImportRun {
                development: true,
                encrypted: true,
                ..Default::default()
            },
        );
        assert!(!keyless.status.success(), "a sealed store imported keyless");
        assert!(
            String::from_utf8_lossy(&keyless.stderr)
                .contains("keyring error: key not found: encryption-key"),
            "{}",
            String::from_utf8_lossy(&keyless.stderr)
        );
        // The command mints no at-rest key: the store keeps its keyring empty
        // of one, and a sealed store therefore imports only with a key its
        // `defradb start` made.
        {
            use keyring::Keyring as _;
            let keyring =
                keyring::FileKeyring::open(sealed_root.path().join("keys"), KEYRING_SECRET)
                    .expect("the keyring the refused run opened");
            assert!(
                matches!(
                    keyring.get("encryption-key"),
                    Err(keyring::Error::NotFound(_))
                ),
                "the refused run minted an at-rest key"
            );
        }
        let at_rest = [7u8; 32];
        let sealed_import = run_in_root(
            sealed_root.path(),
            &backup,
            &ImportRun {
                development: true,
                encrypted: true,
                at_rest_key: Some(at_rest),
                ..Default::default()
            },
        );
        assert!(
            sealed_import.status.success(),
            "{}",
            String::from_utf8_lossy(&sealed_import.stderr)
        );
        assert_eq!(read(state, sealed.path(), None, Some(at_rest)), expected);

        // A backup cut short of its trailer imports what came before it and
        // fails; the whole file afterwards finishes the import.
        DamageBackup {
            into: "cut.car".into(),
            cut_before_trailer: true,
            ..Default::default()
        }
        .execute(state);
        let cut = state.backups.path("cut.car", false).unwrap();
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let stopped = local_import(
            destination.path(),
            &cut,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(!stopped.status.success(), "a cut-off backup imported");
        assert!(
            String::from_utf8_lossy(&stopped.stderr).contains("backup is truncated: no trailer"),
            "{}",
            String::from_utf8_lossy(&stopped.stderr)
        );
        assert!(
            !read(state, destination.path(), None, None)["User"]
                .as_array()
                .unwrap()
                .is_empty(),
            "the cut-short run restored nothing"
        );
        let finished = local_import(
            destination.path(),
            &backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(
            finished.status.success(),
            "{}",
            String::from_utf8_lossy(&finished.stderr)
        );
        assert_eq!(read(state, destination.path(), None, None), expected);

        // A store whose NAC decided who may import: the node, whose identity
        // its keyring holds as `defradb start` keeps one, may; nobody may.
        let secured = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&secured));
        spec.node_identity = Some(1);
        spec.node_acp_owner = Some(identity::node_did(1));
        let owner = TestNode::start(ClientType::InProcess, spec.clone());
        state.block_on(owner.stop());
        drop(owner);
        let secured_did = ::identity::Did::new(identity::node_did(1)).expect("a node DID");
        let node = ::identity::RawIdentity::from_bytes(
            ::identity::KeyType::Secp256k1,
            &identity::node_private_key(1),
        )
        .expect("a valid node key");
        let denied = local_import(
            secured.path(),
            &backup,
            &ImportRun {
                development: true,
                node_key: Some(&node),
                ..Default::default()
            },
        );
        assert!(!denied.status.success(), "an anonymous import passed NAC");
        assert!(
            String::from_utf8_lossy(&denied.stderr)
                .contains("not authorized to perform operation. Permission: backup-import"),
            "{}",
            String::from_utf8_lossy(&denied.stderr)
        );
        assert!(
            collections(state, secured.path()).is_empty(),
            "a denied import wrote to the store"
        );

        // Another identity granted `backup-import` imports, as it does over
        // HTTP: the import's own writes run as the node, so its caller needs
        // only the permission.
        let granted = TestNode::start(ClientType::InProcess, spec.clone());
        state.block_on(async {
            let node = granted.node.as_ref().expect("an in-process node");
            let target = identity::did(2);
            node.with_identity(secured_did.clone())
                .add_nac_actor_relationship("backup-import", &target)
                .await
                .expect("the owner grants backup-import");
            granted.stop().await;
        });
        drop(granted);
        let key = identity::private_key_hex(2);
        let allowed = local_import(
            secured.path(),
            &backup,
            &ImportRun {
                caller: Some(&key),
                development: true,
                node_key: Some(&node),
                ..Default::default()
            },
        );
        assert!(
            allowed.status.success(),
            "{}",
            String::from_utf8_lossy(&allowed.stderr)
        );
        assert_eq!(
            read(state, secured.path(), Some(&secured_did), None),
            expected
        );

        // The node's own identity holds every permission, so importing as it
        // is how the store's owner imports with no node running; the file is
        // recorded by then, so this run applies nothing and still succeeds.
        let key = hex::encode(identity::node_private_key(1));
        let allowed = local_import(
            secured.path(),
            &backup,
            &ImportRun {
                caller: Some(&key),
                development: true,
                node_key: Some(&node),
                ..Default::default()
            },
        );
        assert!(
            allowed.status.success(),
            "{}",
            String::from_utf8_lossy(&allowed.stderr)
        );
        assert_eq!(
            read(state, secured.path(), Some(&secured_did), None),
            expected
        );

        // A fresh store whose node access control is enabled with the caller
        // as its owner, and whose keyring holds no node identity: the
        // import's own writes run as the caller, so its definitions are
        // added rather than refused part way through.
        let opened = tempfile::tempdir_in(root.path()).unwrap();
        let key = identity::private_key_hex(2);
        let caller_did = ::identity::Did::new(identity::did(2)).expect("a caller DID");
        let by_caller = local_import(
            opened.path(),
            &backup,
            &ImportRun {
                caller: Some(&key),
                development: true,
                nac: true,
                ..Default::default()
            },
        );
        assert!(
            by_caller.status.success(),
            "{}",
            String::from_utf8_lossy(&by_caller.stderr)
        );
        assert_eq!(
            read(state, opened.path(), Some(&caller_did), None),
            expected
        );

        // The same with no keyring at all and `acp.node_owner` naming the
        // caller: the store holds no node identity, and the caller it names
        // owns node access control.
        let ownerless = tempfile::tempdir_in(root.path()).unwrap();
        let owner_did = identity::did(3);
        let key = identity::private_key_hex(3);
        let named_owner = local_import(
            ownerless.path(),
            &backup,
            &ImportRun {
                caller: Some(&key),
                development: true,
                no_keyring: true,
                node_owner: Some(&owner_did),
                ..Default::default()
            },
        );
        assert!(
            named_owner.status.success(),
            "{}",
            String::from_utf8_lossy(&named_owner.stderr)
        );
        let owner_did = ::identity::Did::new(owner_did).expect("an owner DID");
        assert_eq!(
            read(state, ownerless.path(), Some(&owner_did), None),
            expected
        );

        // A store whose node access control is owned by another identity,
        // imported by a caller holding only `backup-import`: the import's own
        // writes need `patch-collection`, so it is refused before the import
        // starts rather than after its definitions were merged.
        let under_owner = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&under_owner));
        spec.node_identity = Some(1);
        spec.node_acp_owner = Some(identity::node_did(1));
        let owner = TestNode::start(ClientType::InProcess, spec.clone());
        state.block_on(async {
            let node = owner.node.as_ref().expect("an in-process node");
            node.with_identity(::identity::Did::new(identity::node_did(1)).unwrap())
                .add_nac_actor_relationship("backup-import", &identity::did(2))
                .await
                .expect("the owner grants backup-import");
            owner.stop().await;
        });
        drop(owner);
        let granted_only = local_import(
            under_owner.path(),
            &backup,
            &ImportRun {
                caller: Some(&identity::private_key_hex(2)),
                development: true,
                ..Default::default()
            },
        );
        assert!(
            !granted_only.status.success(),
            "a caller without patch-collection imported"
        );
        assert!(
            String::from_utf8_lossy(&granted_only.stderr)
                .contains("not authorized to perform operation. Permission: patch-collection"),
            "{}",
            String::from_utf8_lossy(&granted_only.stderr)
        );
        assert!(
            collections(state, under_owner.path()).is_empty(),
            "a caller without patch-collection wrote to the store"
        );
        // The refusal comes before the file is read: a file that is not a
        // backup is refused for the same reason, not for its contents.
        let not_a_backup = under_owner.path().join("not-a-backup.car");
        std::fs::write(&not_a_backup, b"not a backup").unwrap();
        let unread = local_import(
            under_owner.path(),
            &not_a_backup,
            &ImportRun {
                caller: Some(&identity::private_key_hex(2)),
                development: true,
                ..Default::default()
            },
        );
        assert!(
            String::from_utf8_lossy(&unread.stderr)
                .contains("not authorized to perform operation. Permission: patch-collection"),
            "{}",
            String::from_utf8_lossy(&unread.stderr)
        );

        // A caller holding neither `backup-import` nor the import's own
        // permissions is told of `backup-import`: the permission the import
        // refuses it for first, as the HTTP import does.
        let unauthorized = local_import(
            under_owner.path(),
            &backup,
            &ImportRun {
                caller: Some(&identity::private_key_hex(4)),
                development: true,
                ..Default::default()
            },
        );
        assert!(
            !unauthorized.status.success(),
            "a caller without backup-import imported"
        );
        assert!(
            String::from_utf8_lossy(&unauthorized.stderr)
                .contains("not authorized to perform operation. Permission: backup-import"),
            "{}",
            String::from_utf8_lossy(&unauthorized.stderr)
        );

        // A store a start gave node access control to, imported with no
        // node identity in the keyring and no `--identity`: there is nothing
        // to write as, so it is refused rather than refused part way.
        let identityless = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&identityless));
        spec.node_identity = Some(1);
        spec.node_acp_owner = Some(identity::node_did(1));
        let owner = TestNode::start(ClientType::InProcess, spec);
        state.block_on(owner.stop());
        drop(owner);
        let refused = local_import(
            identityless.path(),
            &backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(
            !refused.status.success(),
            "an identity-less import into an NAC store ran"
        );
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(
                "a local import into a store whose node access control is enabled needs an identity to write as"
            ),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(
            collections(state, identityless.path()).is_empty(),
            "a refused identity-less import wrote to the store"
        );
    }
}

/// The secret the keyring of a local import's root is locked with.
const KEYRING_SECRET: &str = "local-import-test";

/// How one `defradb backup import --local` runs.
#[derive(Default)]
struct ImportRun<'a> {
    /// The private key `--identity` names.
    caller: Option<&'a str>,
    development: bool,
    /// The node identity the root's keyring holds, as `defradb start` stores
    /// one.
    node_key: Option<&'a ::identity::RawIdentity>,
    /// Whether the config seals the store at rest, and the key the keyring
    /// holds for it; a sealed store without one is never sealed by the
    /// command.
    encrypted: bool,
    at_rest_key: Option<[u8; 32]>,
    /// Whether the config enables node access control at start
    /// (`acp.node_enable`).
    nac: bool,
    /// The DID the config names as node access control's owner
    /// (`acp.node_owner`).
    node_owner: Option<&'a str>,
    /// Whether the config disables the keyring, so the store holds no node
    /// identity at all.
    no_keyring: bool,
    /// The `--key-identity` the run names
    /// (`defra.backup.car.encrypt.keys`).
    key_identity: Option<&'a Path>,
    /// The `--passphrase-file` the run names, which may not exist
    /// (`defra.backup.car.encrypt`).
    passphrase_file: Option<&'a Path>,
}

/// `defradb backup import --local <file>` into the store at `store`: a root
/// whose config names it as the node's datastore.
fn local_import(store: &Path, file: &Path, run: &ImportRun<'_>) -> Output {
    let root = tempfile::tempdir().unwrap();
    let encryption = match run.encrypted {
        true => "  at_rest_encryption: true\n",
        false => "",
    };
    let keyring = match run.no_keyring {
        true => "keyring:\n  disabled: true\n",
        false => "",
    };
    let nac = match run.nac {
        true => "  node_enable: true\n",
        false => "",
    };
    let owner = match run.node_owner {
        Some(did) => format!("  node_owner: {did}\n"),
        None => String::new(),
    };
    std::fs::write(
        root.path().join("config.yaml"),
        format!(
            "datastore:\n  path: {}\n{encryption}{keyring}acp:\n  document_type: local\n{nac}{owner}",
            store.display()
        ),
    )
    .unwrap();
    run_in_root(root.path(), file, run)
}

/// [`local_import`] in the root at `root`, whose config is already written.
fn run_in_root(root: &Path, file: &Path, run: &ImportRun<'_>) -> Output {
    if run.node_key.is_some() || run.at_rest_key.is_some() {
        use keyring::Keyring as _;
        let keyring =
            keyring::FileKeyring::open(root.join("keys"), KEYRING_SECRET).expect("a file keyring");
        if let Some(key) = run.node_key {
            keyring
                .set("node-identity-key", &local_node_identity_encoding(key))
                .expect("store the node identity");
        }
        if let Some(key) = run.at_rest_key {
            keyring
                .set("encryption-key", &key)
                .expect("store the at-rest key");
        }
    }
    let mut command = Command::new(integration_test::rust_binary());
    command
        .env("DEFRA_KEYRING_SECRET", KEYRING_SECRET)
        .arg("--rootdir")
        .arg(root)
        .arg("--keyring-backend")
        .arg("file")
        .arg("--keyring-path")
        .arg(root.join("keys"))
        .arg(format!("--no-keyring={}", run.no_keyring))
        .args(["backup", "import", "--local"]);
    if run.development {
        command.arg("--development");
    }
    if let Some(key) = run.caller {
        command.arg("--identity").arg(key);
    }
    if let Some(identity) = run.key_identity {
        command.arg("--key-identity").arg(identity);
    }
    if let Some(passphrase) = run.passphrase_file {
        command.arg("--passphrase-file").arg(passphrase);
    }
    command
        .arg(file)
        .output()
        .unwrap_or_else(|e| panic!("run defradb: {e}"))
}

/// The identity as the keyring keeps it, as `defradb start` writes it: its key
/// type, `:`, then its private key.
fn local_node_identity_encoding(identity: &::identity::RawIdentity) -> Vec<u8> {
    use ::identity::FullIdentity as _;
    let mut encoded = format!("{}:", identity.identity_key_type()).into_bytes();
    encoded.extend_from_slice(identity.priv_key().raw());
    encoded
}

/// The collections the store at `store` serves, read through a node on it: the
/// record of whether an import wrote anything, since a refused one creates
/// none.
fn collections(state: &State, store: &Path) -> Vec<String> {
    state.block_on(async {
        // No compiled-query cache: two read-back nodes in one test would
        // otherwise contend for its lock in the store's directory.
        let node = Node::builder()
            .data_path(store)
            .with_compiled_queries(false)
            .build()
            .await
            .expect("a node on the store");
        let names = node
            .list_collections()
            .expect("list the store's collections");
        node.shutdown().await.unwrap();
        names
    })
}

/// What the store at `store` holds, read through a node on it as the identity
/// whose DID `identity` names, when one is, with `at_rest` sealing the store
/// when it is named.
fn read(
    state: &State,
    store: &Path,
    identity: Option<&::identity::Did>,
    at_rest: Option<[u8; 32]>,
) -> Value {
    state.block_on(async {
        let mut builder = Node::builder()
            .data_path(store)
            .with_compiled_queries(false);
        if let Some(key) = at_rest {
            builder = builder.with_at_rest_encryption_key(key);
        }
        let node = builder.build().await.expect("a node on the imported store");
        let contents = match identity {
            Some(did) => {
                let response = node.with_identity(did.clone()).execute(QUERY).await;
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                sorted(response.data.expect("query result"))
            }
            None => contents(&node).await,
        };
        node.shutdown().await.unwrap();
        contents
    })
}

/// Creates `doc` in `collection` and answers its document ID.
async fn add(node: &Node, collection: &str, doc: Value) -> String {
    let input: Vec<String> = doc
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| format!("{key}: {value}"))
        .collect();
    let created = query(
        node,
        &format!(
            "mutation {{ add_{collection}(input: {{ {} }}) {{ _docID }} }}",
            input.join(", ")
        ),
    )
    .await;
    created[format!("add_{collection}")][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn query(node: &Node, request: &str) -> Value {
    let response = node.execute(request).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.expect("query result")
}

/// The store's documents and commit CIDs, documents and versions sorted so
/// two reads of one history compare equal.
async fn contents(node: &Node) -> Value {
    sorted(query(node, QUERY).await)
}

fn sorted(mut data: Value) -> Value {
    for collection in ["User", "Book"] {
        let Some(documents) = data.get_mut(collection).and_then(Value::as_array_mut) else {
            continue;
        };
        documents.sort_by(|a, b| a["_docID"].as_str().cmp(&b["_docID"].as_str()));
        for document in documents {
            if let Some(versions) = document.get_mut("_version").and_then(Value::as_array_mut) {
                versions.sort_by(|a, b| a["cid"].as_str().cmp(&b["cid"].as_str()));
            }
        }
    }
    data
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.local_file")]
fn a_local_import_restores_the_store_on_this_machine() {
    testo::action::execute::<State, LocalImportRoundTrip, LocalImportRoundTrip>(
        State::default(),
        &[ActionInstance::Sync(LocalImportRoundTrip)],
    );
}

/// The policy a `Users` collection is bound to in the document ACP case: its
/// owner reads and updates it, a `reader` reads it, and nobody else does.
const POLICY: &str = r#"
description: a local import's policy
name: local import
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportDocumentAcp;

impl Action for LocalImportDocumentAcp {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let source = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let backup = state.backups.path("", false).unwrap();
        let owner = ::identity::Did::new(identity::did(1)).expect("the owner's DID");
        let reader = ::identity::Did::new(identity::did(2)).expect("the reader's DID");
        let stranger = ::identity::Did::new(identity::did(3)).expect("a stranger's DID");

        // A policy-bound document on the exporting node: identity 1's, with a
        // `reader` relationship granted to identity 2, exported while its
        // node runs.
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&source));
        let original = TestNode::start(ClientType::InProcess, spec);
        let node = original.node.as_ref().expect("an in-process node");
        state.block_on(async {
            let scoped = node.with_identity(owner.clone());
            let policy_id = scoped
                .add_dac_policy(POLICY, None)
                .await
                .expect("the policy is added");
            scoped
                .add_collection(&format!(
                    r#"type Users @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
                ))
                .await
                .expect("the collection is added");
            // The request names the owner: the document's creator, and so
            // its owner under its policy.
            let response = node
                .execute_request(
                    query::QueryRequest::new(
                        r#"mutation { add_Users(input: {name: "Ada"}) { _docID } }"#,
                    )
                    .with_identity(Some(owner.clone())),
                )
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let doc_id = response.data.expect("the created document")["add_Users"][0]["_docID"]
                .as_str()
                .expect("a document ID")
                .to_owned();
            // The owner grants the reader: the relationship the import must
            // give back.
            scoped
                .add_dac_actor_relationship("Users", &doc_id, "reader", reader.to_string().as_str())
                .await
                .expect("the reader is granted");
            // The exporting node serves it to the owner, and to nobody else:
            // what the import must give back.
            let as_owner = node
                .execute_request(
                    query::QueryRequest::new("query { Users { name } }")
                        .with_identity(Some(owner.clone())),
                )
                .await;
            assert!(as_owner.errors.is_empty(), "{:?}", as_owner.errors);
            assert_eq!(
                as_owner.data.expect("the owner's read")["Users"],
                json!([{ "name": "Ada" }]),
                "the exporting node serves the owner"
            );
            let as_stranger = node
                .execute_request(
                    query::QueryRequest::new("query { Users { name } }")
                        .with_identity(Some(stranger.clone())),
                )
                .await;
            assert!(as_stranger.errors.is_empty(), "{:?}", as_stranger.errors);
            assert_eq!(
                as_stranger.data.expect("a stranger's read")["Users"],
                json!([]),
                "the exporting node withholds it from a stranger"
            );
            // As the owner: an export carries the documents its caller may
            // read, and an anonymous one carries none of a policy's.
            let mut stream = node
                .with_identity(owner.clone())
                .export_backup(db::backup::ExportOptions::default())
                .await
                .expect("the backup exports");
            let mut file = std::fs::File::create(&backup).unwrap();
            while let Some(chunk) = stream.next().await.unwrap() {
                std::io::Write::write_all(&mut file, &chunk).unwrap();
            }
        });
        state.block_on(original.stop());
        drop(original);

        // Imported into a fresh store on this machine, under local document
        // ACP: the policies, the owner and the relationship come back, so the
        // owner and the reader read the document and nobody else does.
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let imported = local_import(
            destination.path(),
            &backup,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(
            imported.status.success(),
            "{}",
            String::from_utf8_lossy(&imported.stderr)
        );
        let users = |did: &::identity::Did| -> Vec<Value> {
            state.block_on(async {
                let node = Node::builder()
                    .data_path(destination.path())
                    .with_compiled_queries(false)
                    .build()
                    .await
                    .expect("a node on the imported store");
                let response = node
                    .execute_request(
                        query::QueryRequest::new("query { Users { name } }")
                            .with_identity(Some(did.clone())),
                    )
                    .await;
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                node.shutdown().await.unwrap();
                response.data.expect("a query result")["Users"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
        };
        assert_eq!(
            users(&owner),
            vec![json!({ "name": "Ada" })],
            "the owner reads it"
        );
        assert_eq!(
            users(&reader),
            vec![json!({ "name": "Ada" })],
            "the reader reads it"
        );
        assert!(
            users(&stranger).is_empty(),
            "an identity with no relationship read the document"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.local_file")]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_local_import_restores_policies_owners_and_relationships() {
    testo::action::execute::<State, LocalImportDocumentAcp, LocalImportDocumentAcp>(
        State::default(),
        &[ActionInstance::Sync(LocalImportDocumentAcp)],
    );
}

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportRemoteAcp;

impl Action for LocalImportRemoteAcp {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        // A store for the command to find, and a backup of a plain library to
        // read when it gets that far.
        let source = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let backup = state.backups.path("", false).unwrap();
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&source));
        let original = TestNode::start(ClientType::InProcess, spec);
        let node = original.node.as_ref().expect("an in-process node");
        state.block_on(async {
            node.add_collection(LIBRARY).await.unwrap();
            add(node, "Book", json!({ "title": "Notes" })).await;
            let mut stream = node
                .anonymous()
                .export_backup(db::backup::ExportOptions::default())
                .await
                .unwrap();
            let mut file = std::fs::File::create(&backup).unwrap();
            while let Some(chunk) = stream.next().await.unwrap() {
                std::io::Write::write_all(&mut file, &chunk).unwrap();
            }
        });
        state.block_on(original.stop());
        drop(original);

        // A build with the Vera providers can be told to decide document ACP
        // with one, which a local import cannot reach with no node running.
        let store = tempfile::tempdir_in(root.path()).unwrap();
        std::fs::write(
            root.path().join("config.yaml"),
            format!(
                "datastore:\n  path: {}\nacp:\n  document_type: vera\n",
                store.path().display()
            ),
        )
        .unwrap();
        let remote = Command::new(integration_test::vera_cli_binary())
            .env("DEFRA_KEYRING_SECRET", KEYRING_SECRET)
            .arg("--rootdir")
            .arg(root.path())
            .arg("--keyring-backend")
            .arg("file")
            .arg("--keyring-path")
            .arg(root.path().join("keys"))
            .arg("--no-keyring=false")
            .args(["backup", "import", "--local", "--development"])
            .arg(&backup)
            .output()
            .expect("run defradb");
        assert!(
            !remote.status.success(),
            "a node on remote document ACP imported"
        );
        let stderr = String::from_utf8_lossy(&remote.stderr);
        assert!(
            stderr.contains(
                "a local import needs the node's document ACP to be local or none: this node's document ACP is vera"
            ),
            "{stderr}"
        );
        assert!(
            collections(state, store.path()).is_empty(),
            "a refused import wrote to the store"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.local_file")]
fn a_local_import_into_a_node_on_remote_document_acp_is_refused() {
    testo::action::execute::<State, LocalImportRemoteAcp, LocalImportRemoteAcp>(
        State::default(),
        &[ActionInstance::Sync(LocalImportRemoteAcp)],
    );
}

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportSkipped;

impl Action for LocalImportSkipped {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let source = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let (first, second) = (
            state.backups.path("first", false).unwrap(),
            state.backups.path("second", false).unwrap(),
        );
        let owner = ::identity::Did::new(identity::did(1)).expect("the owner's DID");
        let reader = ::identity::Did::new(identity::did(2)).expect("the reader's DID");
        // A policy-bound document of identity 1's, exported, then granted to
        // identity 2 and exported again: the second full backup holds a
        // relationship the first does not.
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&source));
        let original = TestNode::start(ClientType::InProcess, spec);
        let node = original.node.as_ref().expect("an in-process node");
        let ids = state.block_on(async {
            let scoped = node.with_identity(owner.clone());
            let policy_id = scoped
                .add_dac_policy(POLICY, None)
                .await
                .expect("the policy is added");
            scoped
                .add_collection(&format!(
                    r#"type Users @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
                ))
                .await
                .expect("the collection is added");
            let response = node
                .execute_request(
                    query::QueryRequest::new(
                        r#"mutation { add_Users(input: {name: "Ada"}) { _docID } }"#,
                    )
                    .with_identity(Some(owner.clone())),
                )
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let doc_id = response.data.expect("the created document")["add_Users"][0]["_docID"]
                .as_str()
                .expect("a document ID")
                .to_owned();
            for (file, grant) in [(&first, false), (&second, true)] {
                if grant {
                    scoped
                        .add_dac_actor_relationship(
                            "Users",
                            &doc_id,
                            "reader",
                            reader.to_string().as_str(),
                        )
                        .await
                        .expect("the reader is granted");
                }
                let mut stream = node
                    .with_identity(owner.clone())
                    .export_backup(db::backup::ExportOptions::default())
                    .await
                    .expect("the backup exports");
                let mut out = std::fs::File::create(file).unwrap();
                while let Some(chunk) = stream.next().await.unwrap() {
                    std::io::Write::write_all(&mut out, &chunk).unwrap();
                }
            }
            (policy_id, doc_id)
        });
        state.block_on(original.stop());
        drop(original);

        // The first creates the document on this machine's store. The second
        // finds it held: its reader relationship is on a document no import
        // of that file created, so it is skipped, and the command prints it.
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let run = ImportRun {
            development: true,
            ..Default::default()
        };
        let created = local_import(destination.path(), &first, &run);
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&created.stdout),
            format!("Backup imported from: {}\n", first.display())
        );
        let skipped = local_import(destination.path(), &second, &run);
        assert!(
            skipped.status.success(),
            "{}",
            String::from_utf8_lossy(&skipped.stderr)
        );
        let (policy_id, doc_id) = ids;
        assert_eq!(
            String::from_utf8_lossy(&skipped.stdout),
            format!(
                "Backup imported from: {}\nSkipped 1 relationship(s) on documents and collections no import of this file or its chain created:\n  policy={policy_id} resource=users object={doc_id} relation=reader subject={reader}\n",
                second.display()
            )
        );
    }
}

/// `defradb backup import --local` prints, after the file it imported, each
/// relationship it skipped on a document no import of the file created
/// (`defra.backup.car.import.access_control`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local_file")]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_local_import_prints_the_relationships_it_skipped() {
    testo::action::execute::<State, LocalImportSkipped, LocalImportSkipped>(
        State::default(),
        &[ActionInstance::Sync(LocalImportSkipped)],
    );
}

/// An age recipient and the identity that opens it, as `age-keygen` writes
/// them.
const RECIPIENT: &str = "age1htyq3wktz602lkqacc0ewly7dcen4tpc36nk2xcc45sctlvka5wqtdmlcp";
/// A second identity, the recipient's stranger.
const OTHER_IDENTITY: &str =
    "AGE-SECRET-KEY-19PYZ7KV5FPZX2AN43JD038V2MTHS7NDHKPWCGDLQEMZ3298ZME2SG5K4QC";

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportWrongIdentity;

impl Action for LocalImportWrongIdentity {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let source = Arc::new(tempfile::tempdir_in(root.path()).unwrap());
        let backup = state.backups.path("encrypted.car", false).unwrap();

        // A plain backup, then encrypted with an identity the importing run
        // does not have.
        let mut spec = NodeSpec::default();
        spec.dir = Some(Arc::clone(&source));
        let original = TestNode::start(ClientType::InProcess, spec);
        let node = original.node.as_ref().expect("an in-process node");
        let plaintext = state.block_on(async {
            node.add_collection(LIBRARY).await.unwrap();
            add(node, "User", json!({ "name": "Ada" })).await;
            let mut stream = node
                .anonymous()
                .export_backup(db::backup::ExportOptions::default())
                .await
                .unwrap();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await.unwrap() {
                bytes.extend_from_slice(&chunk);
            }
            bytes
        });
        state.block_on(original.stop());
        drop(original);
        let cipher = db::backup::Cipher::parse(&[RECIPIENT.to_owned()], None)
            .unwrap()
            .unwrap();
        let encrypted = state
            .block_on(db::backup::encrypt_all(None, &cipher, plaintext))
            .unwrap();
        std::fs::write(&backup, &encrypted).unwrap();
        let wrong = state.backups.key("wrong.txt", OTHER_IDENTITY).unwrap();

        // A readable identity that does not open the archive is refused
        // before an import transaction or its turn is written.
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let refused = local_import(
            destination.path(),
            &backup,
            &ImportRun {
                development: true,
                key_identity: Some(&wrong),
                ..Default::default()
            },
        );
        assert!(!refused.status.success(), "a wrong identity imported");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("the backup's identity does not decrypt it"),
            "{stderr}"
        );
        assert!(
            collections(state, destination.path()).is_empty(),
            "a refused import wrote a collection"
        );
        assert!(
            system_keys(state, destination.path(), b"/backup/").is_empty(),
            "a refused import wrote to the backup systemstore"
        );
    }
}

/// The systemstore keys the store at `store` holds under `prefix`.
fn system_keys(state: &State, store: &Path, prefix: &[u8]) -> Vec<Vec<u8>> {
    use storage::corekv::{IterOptions, Iterator as _};
    state.block_on(async {
        let node = Node::builder()
            .data_path(store)
            .with_compiled_queries(false)
            .build()
            .await
            .expect("a node on the store");
        let txn = node.database().new_txn(true).await.unwrap();
        let mut iterator = txn
            .systemstore()
            .unwrap()
            .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
            .await
            .unwrap();
        let mut keys = Vec::new();
        while let Some(pair) = iterator.next().await.unwrap() {
            keys.push(pair.key);
        }
        let _ = txn.discard();
        node.shutdown().await.unwrap();
        keys
    })
}

#[test]
#[mantra_macros::req_test("defra.backup.car.encrypt.keys")]
fn a_local_import_with_a_wrong_identity_writes_no_import_turn() {
    testo::action::execute::<State, LocalImportWrongIdentity, LocalImportWrongIdentity>(
        State::default(),
        &[ActionInstance::Sync(LocalImportWrongIdentity)],
    );
}

#[derive(Clone, Debug, serde::Serialize)]
struct LocalImportJsonBackup;

impl Action for LocalImportJsonBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir_in(root.path()).unwrap();
        let json = root.path().join("old-json-backup.json");
        std::fs::write(&json, r#"{"User":[{"_docID":"bae-1","name":"Ada"}]}"#).unwrap();
        let refused = local_import(
            destination.path(),
            &json,
            &ImportRun {
                development: true,
                ..Default::default()
            },
        );
        assert!(!refused.status.success(), "a JSON backup imported");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains(
                "the file is a JSON backup, which this version no longer imports: convert a Go \
                 DefraDB node's store with `defradb-convert <go-root> -o <file.car>` and import \
                 the backup it writes"
            ),
            "{stderr}"
        );
        assert!(
            collections(state, destination.path()).is_empty(),
            "a refused JSON import wrote to the store"
        );
        for prefix in [
            b"/backup/imported/".as_slice(),
            b"/backup/created/",
            b"/backup/relationships/",
        ] {
            assert!(
                system_keys(state, destination.path(), prefix).is_empty(),
                "a refused JSON import wrote backup content under {}",
                String::from_utf8_lossy(prefix)
            );
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.not_a_backup")]
fn a_local_import_refuses_a_json_backup() {
    testo::action::execute::<State, LocalImportJsonBackup, LocalImportJsonBackup>(
        State::default(),
        &[ActionInstance::Sync(LocalImportJsonBackup)],
    );
}
