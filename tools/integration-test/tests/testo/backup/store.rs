//! Store backups (`defra.backup.store`): a running node's whole store backed
//! up into its backup directory, listed and purged there through the
//! embedded node, HTTP and the CLI, and restored with no node running.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddNACActorRelationship, Close, CreateStoreBackup,
    CutStoreRestoreShort, ListStoreBackups, NewNode, PurgeStoreBackups, Request,
    RestoreStoreBackup, Start,
};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: backup-store";

const NOT_DEVELOPMENT: &str = "operation not permitted whilst development mode is disabled";

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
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

/// A node whose store is on disk, with `start_args` as `defradb start`'s
/// flags, and the `User` collection, its name indexed.
fn node_on_disk(start_args: &[&str], common: Common) -> Vec<Actions> {
    vec![
        NewNode {
            database_dir: Some(String::new()),
            start_args: start_args.iter().copied().map(Text::from).collect(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String @index }".into(),
            common,
            ..Default::default()
        }
        .into(),
    ]
}

fn add_user(name: &str, common: Common) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        common,
        ..Default::default()
    }
    .into()
}

fn create_as(common: Common, id: u64) -> Actions {
    CreateStoreBackup {
        expected_data: json!({ "id": id, "copied": true }),
        common,
        ..Default::default()
    }
    .into()
}

fn create(id: u64) -> Actions {
    create_as(Common::default(), id)
}

fn listed_as(common: Common, ids: &[u64]) -> Actions {
    let backups: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
    ListStoreBackups {
        expected_data: json!(backups),
        common,
        ..Default::default()
    }
    .into()
}

fn listed(ids: &[u64]) -> Actions {
    listed_as(Common::default(), ids)
}

fn purge(keep: usize) -> Actions {
    PurgeStoreBackups {
        keep,
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

fn close() -> Actions {
    Close {
        keep_data: true,
        ..Default::default()
    }
    .into()
}

fn start() -> Actions {
    Start::default().into()
}

/// Restores backup `id` (the newest when `None`) into a new directory the
/// node then starts on; `restored` is the id restored.
fn restore(id: Option<u64>, restored: u64) -> Actions {
    RestoreStoreBackup {
        id,
        expected_data: json!({ "restored": restored }),
        ..Default::default()
    }
    .into()
}

/// The node's users must be `names`, and the indexed name must find each.
fn users_are(names: &[&str]) -> Vec<Actions> {
    let users: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
    let mut checks: Vec<Actions> = vec![Request {
        request: "query { User { name } }".into(),
        expected_data: json!({ "User": m::unordered(json!(users)) }),
        ..Default::default()
    }
    .into()];
    checks.extend(names.iter().map(|name| {
        Actions::from(Request {
            request: format!(r#"query {{ User(filter: {{name: {{_eq: "{name}"}}}}) {{ name }} }}"#)
                .into(),
            expected_data: json!({ "User": [{ "name": name }] }),
            ..Default::default()
        })
    }));
    checks
}

/// A backup holds every write acknowledged before it was asked for and none
/// after; restored offline into an empty directory, the node started there
/// answers its queries, through its index too, as the backed-up node did.
#[test]
#[mantra_macros::req_test("defra.backup.store.create")]
#[mantra_macros::req_test("defra.backup.store.list")]
#[mantra_macros::req_test("defra.backup.store.restore.command")]
fn a_store_backup_restored_offline_answers_the_same_queries() {
    let mut actions = node_on_disk(&[], Common::default());
    actions.extend([
        listed(&[]),
        add_user("Shahzad", Common::default()),
        create(1),
        add_user("Fred", Common::default()),
        create(2),
        add_user("Chris", Common::default()),
        listed(&[1, 2]),
        close(),
        restore(Some(1), 1),
        start(),
    ]);
    actions.extend(users_are(&["Shahzad"]));
    actions.extend([close(), restore(None, 2), start()]);
    actions.extend(users_are(&["Shahzad", "Fred"]));
    actions.push(listed(&[1, 2]));
    run(actions);
}

/// A purge keeps the newest backups, which still restore; the ones it
/// deleted are gone.
#[test]
#[mantra_macros::req_test("defra.backup.store.purge")]
#[mantra_macros::req_test("defra.backup.store.restore.source")]
fn a_purge_keeps_only_the_newest_store_backups() {
    let mut actions = node_on_disk(&[], Common::default());
    actions.extend([
        add_user("Shahzad", Common::default()),
        create(1),
        add_user("Fred", Common::default()),
        create(2),
        add_user("Chris", Common::default()),
        create(3),
        purge(1),
        listed(&[3]),
        close(),
        RestoreStoreBackup {
            id: Some(1),
            expected_error: Some("holds no store backup 1".into()),
            ..Default::default()
        }
        .into(),
        restore(None, 3),
        start(),
    ]);
    actions.extend(users_are(&["Shahzad", "Fred", "Chris"]));
    actions.extend([purge(0), listed(&[])]);
    run(actions);
}

/// With node access control, creating, listing and purging need
/// `backup-store`: no identity and another identity are refused, and
/// `backup-export` does not stand in for it; once granted, the identity
/// backs up, as the owner does.
#[test]
#[mantra_macros::req_test("defra.backup.store.access")]
fn store_backups_need_backup_store_under_node_access_control() {
    let refused = |common: Common| -> Vec<Actions> {
        vec![
            CreateStoreBackup {
                expected_error: Some(NOT_AUTHORIZED.into()),
                common: common.clone(),
                ..Default::default()
            }
            .into(),
            ListStoreBackups {
                expected_error: Some(NOT_AUTHORIZED.into()),
                common: common.clone(),
                ..Default::default()
            }
            .into(),
            PurgeStoreBackups {
                expected_error: Some(NOT_AUTHORIZED.into()),
                common,
                ..Default::default()
            }
            .into(),
        ]
    };
    let grant = |relation: &str| -> Actions {
        AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed(1),
            ..Default::default()
        }
        .into()
    };
    let mut actions: Vec<Actions> = vec![
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
        close(),
        Start {
            enable_nac: true,
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String @index }".into(),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        add_user("Shahzad", as_seed(1)),
    ];
    actions.extend(refused(Common::default()));
    actions.extend(refused(as_seed(2)));
    actions.push(grant("backup-export"));
    actions.extend(refused(as_seed(2)));
    actions.extend([
        grant("backup-store"),
        create_as(as_seed(2), 1),
        create_as(as_seed(1), 2),
        listed_as(as_seed(2), &[1, 2]),
    ]);
    run(actions);
}

/// Without node access control, only a node in development mode serves
/// store backups.
#[test]
#[mantra_macros::req_test("defra.backup.store.access")]
fn a_node_out_of_development_mode_refuses_store_backups() {
    let mut actions = node_on_disk(&["--no-p2p"], Common::default());
    actions.extend([
        add_user("Shahzad", Common::default()),
        CreateStoreBackup {
            expected_error: Some(NOT_DEVELOPMENT.into()),
            ..Default::default()
        }
        .into(),
        ListStoreBackups {
            expected_error: Some(NOT_DEVELOPMENT.into()),
            ..Default::default()
        }
        .into(),
        PurgeStoreBackups {
            expected_error: Some(NOT_DEVELOPMENT.into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A restore into the store directory of a running node is refused before
/// it writes anything, and the node goes on answering.
#[test]
#[mantra_macros::req_test("defra.backup.store.restore.live")]
fn a_restore_into_a_running_nodes_store_is_refused() {
    let mut actions = node_on_disk(&[], Common::default());
    actions.extend([
        add_user("Shahzad", Common::default()),
        create(1),
        add_user("Fred", Common::default()),
        RestoreStoreBackup {
            into_node_store: true,
            expected_error: Some(
                "is in use by a running node: stop the node before restoring into it".into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(users_are(&["Shahzad", "Fred"]));
    run(actions);
}

/// A restore into a stopped node's own store is refused, and the node
/// starts on its store as it was.
#[test]
#[mantra_macros::req_test("defra.backup.store.restore.live")]
fn a_restore_into_a_stopped_nodes_store_is_refused() {
    let mut actions = node_on_disk(&[], Common::default());
    actions.extend([
        add_user("Shahzad", Common::default()),
        create(1),
        add_user("Fred", Common::default()),
        close(),
        RestoreStoreBackup {
            into_node_store: true,
            expected_error: Some("already holds a store: restore into an empty directory".into()),
            ..Default::default()
        }
        .into(),
        start(),
    ]);
    actions.extend(users_are(&["Shahzad", "Fred"]));
    run(actions);
}

/// A node refuses to start on a store directory a restore was cut short in,
/// and the restore run again clears what it left and brings the backup back.
#[test]
#[mantra_macros::req_test("defra.backup.store.restore.live")]
fn a_node_refuses_a_store_a_restore_was_cut_short_in_until_it_runs_again() {
    let mut actions = node_on_disk(&[], Common::default());
    actions.extend([
        add_user("Shahzad", Common::default()),
        create(1),
        add_user("Fred", Common::default()),
        close(),
        CutStoreRestoreShort::default().into(),
        Start {
            expected_error: Some("was cut short: run defradb storage restore again".into()),
            ..Default::default()
        }
        .into(),
        RestoreStoreBackup {
            into_node_store: true,
            expected_data: json!({ "restored": 1 }),
            ..Default::default()
        }
        .into(),
        start(),
    ]);
    actions.extend(users_are(&["Shahzad"]));
    run(actions);
}

/// A node that keeps its store in memory has no store backups.
#[test]
#[mantra_macros::req_test("defra.backup.store.memory")]
fn a_node_with_its_store_in_memory_has_no_store_backups() {
    run(vec![
        NewNode::default().into(),
        CreateStoreBackup {
            expected_error: Some(
                "store backups need a store on disk, and this node keeps its store in memory"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
}

/// The key a store is sealed under at rest in [`EncryptedRoundTrip`].
const AT_REST_KEY: [u8; 32] = [0x3c; 32];

/// A node whose store is encrypted at rest backs it up; the backup restores
/// only with that key, and the node started on the restored store with it
/// answers as before.
#[derive(Clone, Debug, Serialize)]
struct EncryptedRoundTrip;

impl Action for EncryptedRoundTrip {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let (data, backups) = (root.path().join("data"), root.path().join("backups"));
        let users = state.block_on(async {
            let node = integration_test::node_builder()
                .data_path(&data)
                .with_backup_dir(&backups)
                .with_at_rest_encryption_key(AT_REST_KEY)
                .with_development(true)
                .build()
                .await
                .unwrap();
            node.add_collection("type User { name: String }")
                .await
                .unwrap();
            let added = node
                .execute(r#"mutation { add_User(input: {name: "Shahzad"}) { name } }"#)
                .await;
            assert!(added.errors.is_empty(), "{:?}", added.errors);
            let backup = node.create_store_backup().await.unwrap();
            assert_eq!(backup.id(), 1);
            let users = node.execute("query { User { name } }").await.data;
            node.shutdown().await.unwrap();
            users
        });

        let into = root.path().join("restored");
        let refused = storage::restore_store_backup(
            &backups,
            None,
            &into,
            &storage::RegolithStoreOptions::default(),
        )
        .unwrap_err();
        assert!(
            refused.to_string().contains(
                "store backup 1 is encrypted at rest: restore it with the node's at-rest encryption key"
            ),
            "{refused}"
        );
        let left: Vec<String> = std::fs::read_dir(&into)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(
            left,
            ["LOCK"],
            "a refused restore leaves only the store directory's lock file"
        );
        let sealed = storage::RegolithStoreOptions::default().with_encryption_key(AT_REST_KEY);
        assert_eq!(
            storage::restore_store_backup(&backups, None, &into, &sealed).unwrap(),
            1
        );

        state.block_on(async {
            let restored = integration_test::node_builder()
                .data_path(&into)
                .with_at_rest_encryption_key(AT_REST_KEY)
                .build()
                .await
                .unwrap();
            let answered = restored.execute("query { User { name } }").await;
            assert!(answered.errors.is_empty(), "{:?}", answered.errors);
            assert_eq!(answered.data, users);
            assert_eq!(users, Some(json!({ "User": [{ "name": "Shahzad" }] })));
            restored.shutdown().await.unwrap();
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.store.restore.encrypted")]
fn a_store_encrypted_at_rest_restores_only_with_its_key() {
    testo::action::execute::<State, EncryptedRoundTrip, EncryptedRoundTrip>(
        State::default(),
        &[testo::action::ActionInstance::Sync(EncryptedRoundTrip)],
    );
}

/// An embedded node whose backup directory is inside its store directory
/// does not start.
#[derive(Clone, Debug, Serialize)]
struct BackupDirectoryInsideStore;

impl Action for BackupDirectoryInsideStore {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let refused = state.block_on(async {
            integration_test::node_builder()
                .data_path(&data)
                .with_backup_dir(data.join("backups"))
                .with_development(true)
                .build()
                .await
                .err()
                .expect("a node whose backups are inside its store does not start")
        });
        let refused = refused.to_string();
        assert!(
            refused.contains("/backups is inside the store directory ")
                && refused.ends_with("/data: choose a directory outside it"),
            "{refused}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.backup.store.directory")]
fn a_node_whose_backup_directory_is_inside_its_store_does_not_start() {
    testo::action::execute::<State, BackupDirectoryInsideStore, BackupDirectoryInsideStore>(
        State::default(),
        &[testo::action::ActionInstance::Sync(
            BackupDirectoryInsideStore,
        )],
    );
}
