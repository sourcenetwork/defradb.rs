//! A lens whose config commits durably stays committed when registering it in
//! the lens store fails afterwards: it is owed, known as a migration, and
//! registered when it is next used.

use std::sync::Arc;

use db::database::DB;
use db::txn::registry::DbTransactionRegistry;
use futures::TryStreamExt;
use lens::{LensConfig, LensDoc, LensDocStream, LensModule, TransformId, TransformStore};
use query::txn::TransactionRegistry;
use storage::corekv::Key;
use storage::keys::systemstore::LensConfigKey;
use storage::RegolithStore;

use crate::common::gated_lens_store::GatedStore;
use crate::common::refusing_lens_store::RefusingStore;

/// A database with a `Users` collection whose lens store refuses registration,
/// in development mode so a lens may name its module by a path.
async fn node() -> (Arc<DB>, Arc<RefusingStore>) {
    let store = RefusingStore::refusing();
    let options = db::DbOptions::new().with_development(true);
    let mut raw = DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap();
    raw.set_lens_store(store.clone());
    let db = Arc::new(raw);
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Users { name: String }",
    )
    .await
    .unwrap();
    (db, store)
}

fn config(source: &str, destination: &str) -> LensConfig {
    LensConfig::new(
        source,
        destination,
        LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
    )
}

async fn run(db: &DB, id: &TransformId) -> lens::Result<Vec<LensDoc>> {
    let mut doc = LensDoc::new();
    doc.insert("name".to_string(), serde_json::json!("Ada"));
    let docs: LensDocStream = Box::pin(futures::stream::iter(vec![doc]));
    db.lens_store().transform(id, docs)?.try_collect().await
}

/// The committed lens `id` is owed: known, refused while registration fails,
/// and registered by its first use once registration succeeds.
async fn assert_owed_until_used(db: &DB, store: &RefusingStore, id: &TransformId) {
    assert!(!store.inner.has_transform(id), "registration was refused");
    assert!(
        db.has_migration(id),
        "a committed migration is known while its registration is owed"
    );
    assert!(db
        .lens_store()
        .list()
        .await
        .unwrap()
        .contains_key(&id.to_string()));

    let error = run(db, id)
        .await
        .expect_err("a use while registration fails reports why");
    assert!(
        error.to_string().contains("registration refused"),
        "{error}"
    );
    assert!(!store.inner.has_transform(id));

    store.allow();
    let docs = run(db, id)
        .await
        .expect("the owed lens registers when it is used");
    assert_eq!(docs.len(), 1);
    assert!(store.inner.has_transform(id));
    assert!(db.has_migration(id));
}

#[cfg(feature = "wasmtime-runtime")]
#[test]
#[mantra_macros::req_test("defra.lens.forward_exports")]
fn a_refused_migration_does_not_create_or_clear_an_owed_lens() {
    workers::block_on(async {
        let db = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
        let context = defra_core::RequestContext::ambient();
        let invalid = config("users-v1", "users-v2");
        let (cid, _) = defra_core::build_lens_ipld_blocks(&[defra_core::LensModuleParts {
            wasm_bytes: invalid.lenses[0].module.as_deref().unwrap(),
            inverse: false,
            arguments: &[],
        }])
        .unwrap();
        let id = TransformId::new(cid.to_string());
        let expected = "lens error: failed to load WASM module: expected a non-shared memory export named `memory`";

        let error = db.set_migration(invalid.clone(), None).await.unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(!db.has_migration(&id));
        assert!(db.list_lenses_as(&context).await.unwrap().is_empty());

        // The same bytes can already be durable, e.g. from a previous release.
        // Refusing a new attempt must not erase that existing obligation.
        db.commit_synced_lens(id.clone(), invalid.clone()).await.unwrap();
        assert!(db.has_migration(&id));
        let error = db.set_migration(invalid, None).await.unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(db.has_migration(&id));
        assert!(db.list_lenses_as(&context).await.unwrap().contains_key(&id.to_string()));
    })
    .unwrap()
}

#[test]
fn a_transaction_migration_commits_when_its_registration_fails() {
    workers::block_on(async {
        let (db, store) = node().await;
        let registry = DbTransactionRegistry::new(db.clone());
        let txn_id = registry.begin(false).await.unwrap();
        let id = registry
            .set_migration_in_txn(&txn_id, config("users-v1", "users-v2"), None)
            .await
            .unwrap();

        registry
            .commit(&txn_id)
            .await
            .expect("the commit stands when the registration after it fails");

        assert_owed_until_used(&db, &store, &id).await;
    })
    .unwrap()
}

#[test]
fn an_added_lens_is_returned_when_its_registration_fails() {
    workers::block_on(async {
        let (db, store) = node().await;
        let id = db
            .add_lens(config("", ""))
            .await
            .expect("the lens is committed, so adding it succeeds");

        assert_owed_until_used(&db, &store, &id).await;
    })
    .unwrap()
}

/// A use of one document, the call every lensed read and migration makes,
/// also registers an owed lens first, and reports why while it cannot.
#[test]
fn a_one_document_use_registers_an_owed_lens() {
    workers::block_on(async {
        let (db, store) = node().await;
        let id = db
            .add_lens(config("", ""))
            .await
            .expect("the lens is committed, so adding it succeeds");
        let mut doc = LensDoc::new();
        doc.insert("name".to_string(), serde_json::json!("Ada"));

        let error = db
            .lens_store()
            .transform_doc(&id, doc.clone(), false)
            .await
            .expect_err("a use while registration fails reports why");
        assert!(
            error.to_string().contains("registration refused"),
            "{error}"
        );

        store.allow();
        let migrated = db
            .lens_store()
            .transform_doc(&id, doc.clone(), false)
            .await
            .expect("the owed lens registers when it is used");
        assert_eq!(migrated, doc);
        assert!(store.inner.has_transform(&id));
    })
    .unwrap()
}

/// A lens added in a transaction is written into it: its config and blocks are
/// durable with the commit, and nothing reads its module path afterwards.
#[test]
fn a_lens_added_in_a_transaction_is_durable_with_its_commit() {
    workers::block_on(async {
        let (db, store) = node().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lens.wasm");
        std::fs::write(&path, b"\0asm\x01\0\0\0").unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        let txn_id = registry.begin(false).await.unwrap();
        let id = registry
            .add_lens_in_txn(
                &txn_id,
                LensConfig::new(
                    "",
                    "",
                    LensModule::from_path(format!("file://{}", path.display())),
                ),
            )
            .await
            .unwrap();

        std::fs::remove_file(&path).unwrap();
        registry.commit(&txn_id).await.unwrap();

        let txn = db.new_txn(true).await.unwrap();
        assert!(
            txn.systemstore()
                .unwrap()
                .get(&LensConfigKey::new(id.to_string()).bytes())
                .await
                .unwrap()
                .is_some(),
            "the lens config commits with the transaction"
        );
        let root = cid::Cid::try_from(id.to_string().as_str()).unwrap();
        assert!(
            txn.blockstore()
                .unwrap()
                .get(&root.to_bytes())
                .await
                .unwrap()
                .is_some(),
            "the lens blocks commit with the transaction"
        );
        txn.discard().unwrap();
        assert_owed_until_used(&db, &store, &id).await;
    })
    .unwrap()
}

/// The transform a patched version names, once the version is visible.
fn visible_transform(db: &DB) -> TransformId {
    let collection = db.require_collection("Users").unwrap();
    let transform = collection
        .schema()
        .previous_version
        .as_ref()
        .and_then(|source| source.transform.clone())
        .expect("the patched version names its transform");
    TransformId::new(transform)
}

/// A request that sees a patched version finds its transform even while the
/// registration after the commit has not finished: the lens is owed from the
/// moment the version is published.
#[test]
#[mantra_macros::req_test("defra.collection_version.migrations.transform_with_version")]
fn a_patched_version_finds_its_transform_before_registration_finishes() {
    workers::block_on(async {
        let store = GatedStore::new();
        let mut raw = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        raw.set_lens_store(store.clone());
        let db = Arc::new(raw);
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();

        let context = defra_core::RequestContext::ambient();
        let patch = db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            Some(config("", "")),
        );
        let concurrent = async {
            store.entered.wait().await;
            let id = visible_transform(&db);
            assert!(!store.inner.has_transform(&id), "registration is held");
            let docs = run(&db, &id)
                .await
                .expect("a request that sees the version finds its transform");
            assert_eq!(docs.len(), 1);
            store.release();
        };
        let (patched, ()) = futures::join!(patch, concurrent);
        patched.unwrap();
        assert!(store.inner.has_transform(&visible_transform(&db)));
    })
    .unwrap()
}

/// The same holds for a migration set in an explicit transaction.
#[test]
#[mantra_macros::req_test("defra.collection_version.migrations.transform_with_version")]
fn a_transaction_migration_finds_its_transform_before_registration_finishes() {
    workers::block_on(async {
        let store = GatedStore::new();
        let mut raw = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        raw.set_lens_store(store.clone());
        let db = Arc::new(raw);
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();
        let v1 = db
            .require_collection("Users")
            .unwrap()
            .version_id()
            .to_string();
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let v2 = db
            .require_collection("Users")
            .unwrap()
            .version_id()
            .to_string();
        let registry = DbTransactionRegistry::new(db.clone());
        let txn_id = registry.begin(false).await.unwrap();
        let id = registry
            .set_migration_in_txn(&txn_id, config(&v1, &v2), None)
            .await
            .unwrap();

        let commit = registry.commit(&txn_id);
        let concurrent = async {
            store.entered.wait().await;
            assert_eq!(visible_transform(&db), id);
            assert!(!store.inner.has_transform(&id), "registration is held");
            let docs = run(&db, &id)
                .await
                .expect("a request that sees the migration finds its transform");
            assert_eq!(docs.len(), 1);
            store.release();
        };
        let (committed, ()) = futures::join!(commit, concurrent);
        committed.unwrap();
        assert!(store.inner.has_transform(&id));
    })
    .unwrap()
}
