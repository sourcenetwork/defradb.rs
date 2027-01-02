//! A collection from before built-in GraphQL type names were reserved: adding
//! its SDL again only if missing keeps it.

use db::DbTransactionRegistry;
use defra_core::RequestContext;
use query::txn::TransactionRegistry;
use schema::{CollectionVersion, IfExists};
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};

use super::*;

const COMMIT: &str = "type Commit { name: String }";
const RESERVED: &str = "schema error: schema type already exists. Name: Commit";

trait RewriteCallback: FnOnce(&mut serde_json::Value) {}

impl<CallbackImplementation> RewriteCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&mut serde_json::Value)
{
}

/// Rewrite the stored definition of the collection registered as `name`, and
/// reload. No client creates a collection under a built-in name now, so a
/// store holding one is made from one of another name.
async fn rewrite<F>(db: &DB, name: &str, registered: Option<&str>, edit: F) -> CollectionVersion
where
    F: RewriteCallback,
{
    let version_id = db
        .get_collection(name)
        .unwrap()
        .unwrap()
        .version_id()
        .to_owned();
    let txn = db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let key = CollectionKey::new(&version_id).bytes();
    let mut definition: serde_json::Value =
        serde_json::from_slice(&systemstore.get(&key).await.unwrap().unwrap()).unwrap();
    edit(&mut definition);
    let stored = serde_json::from_value(definition.clone()).unwrap();
    systemstore
        .set(&key, &serde_json::to_vec(&definition).unwrap())
        .await
        .unwrap();
    systemstore
        .delete(&CollectionNameKey::new(name).bytes())
        .await
        .unwrap();
    if let Some(registered) = registered {
        systemstore
            .set(
                &CollectionNameKey::new(registered).bytes(),
                version_id.as_bytes(),
            )
            .await
            .unwrap();
    }
    drop(systemstore);
    txn.commit().await.unwrap();
    db.load_collections().await.unwrap();
    stored
}

/// A database whose `Commit` is active and concrete.
async fn with_commit_from_before() -> (Arc<DB>, CollectionVersion) {
    let db = new_db();
    db.add_collection(&RequestContext::default(), "type Legacy { name: String }")
        .await
        .unwrap();
    let stored = rewrite(&db, "Legacy", Some("Commit"), |definition| {
        definition["Name"] = "Commit".into();
    })
    .await;
    assert!(db.get_collection("Commit").unwrap().is_some());
    (db, stored)
}

fn version_ids(versions: &[CollectionVersion]) -> Vec<String> {
    versions.iter().map(|v| v.version_id.clone()).collect()
}

/// Add `sdl` in a transaction of its own, committing what succeeds.
async fn add_in_txn(
    db: &Arc<DB>,
    sdl: &str,
    if_exists: IfExists,
) -> Result<Vec<CollectionVersion>, String> {
    let ctx = RequestContext::default();
    let registry = DbTransactionRegistry::new(Arc::clone(db));
    let handle = registry.begin_as(&ctx, false).await.unwrap();
    let added = registry
        .add_collection(&ctx, handle.as_str(), sdl, if_exists)
        .await
        .map_err(|error| error.to_string());
    match &added {
        Ok(_) => registry.commit(&handle).await.unwrap(),
        Err(_) => registry.discard(&handle).await.unwrap(),
    }
    added
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn adding_again_keeps_a_collection_from_before_its_name_was_reserved() {
    workers::block_on(async {
        let (db, stored) = with_commit_from_before().await;
        let ctx = RequestContext::default();
        let kept = db
            .add_collection_with(&ctx, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_or_else(|error| panic!("the stored collection was judged again: {error}"));
        assert_eq!(version_ids(&kept), std::slice::from_ref(&stored.version_id));

        let beside = db
            .add_collection_with(
                &ctx,
                &format!("{COMMIT} type Note {{ about: Commit }}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap();
        assert_eq!(beside[0].version_id, stored.version_id);
        assert_eq!(db.list_collections().unwrap().len(), 2);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn adding_again_in_a_transaction_keeps_a_collection_from_before() {
    workers::block_on(async {
        let (db, stored) = with_commit_from_before().await;
        let kept = add_in_txn(&db, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_or_else(|error| panic!("the stored collection was judged again: {error}"));
        assert_eq!(version_ids(&kept), std::slice::from_ref(&stored.version_id));
        assert_eq!(db.list_collections().unwrap().len(), 1);

        let beside = add_in_txn(
            &db,
            &format!("{COMMIT} type Note {{ about: Commit }}"),
            IfExists::KeepSame,
        )
        .await
        .unwrap();
        assert_eq!(beside[0].version_id, stored.version_id);
        assert_eq!(db.list_collections().unwrap().len(), 2);
    })
    .unwrap()
}

/// Keeping one collection exempts that one only, and only from the check of
/// its name.
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn only_the_kept_collection_is_exempt() {
    const CASES: &[(&str, IfExists, &str)] = &[
        (COMMIT, IfExists::Refuse, RESERVED),
        (
            "type Commit { name: String age: Int }",
            IfExists::KeepSame,
            "collection already exists with a different definition. Name: Commit",
        ),
        (
            "type Commit { name: String } type Signature { name: String }",
            IfExists::KeepSame,
            "schema error: schema type already exists. Name: Signature",
        ),
    ];
    workers::block_on(async {
        let (db, _) = with_commit_from_before().await;
        let ctx = RequestContext::default();
        for (sdl, if_exists, refusal) in CASES {
            let error = db
                .add_collection_with(&ctx, sdl, *if_exists)
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), *refusal, "{sdl}");
            let error = add_in_txn(&db, sdl, *if_exists).await.unwrap_err();
            assert!(error.ends_with(refusal), "{sdl}: {error}");
            assert_eq!(db.list_collections().unwrap().len(), 1, "{sdl}");
        }
    })
    .unwrap()
}

/// An active placeholder is kept by an add that names it, yet holds no
/// collection under its name.
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn a_placeholder_does_not_exempt_its_name() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, "type Users { name: String }")
            .await
            .unwrap();
        for patch in [
            r#"[{"op":"replace","path":"/Users/IsPlaceholder","value":true}]"#,
            r#"[{"op":"replace","path":"/Users/Name","value":"Commit"}]"#,
        ] {
            db.patch_collection(&ctx, patch, None).await.unwrap();
        }
        let error = db
            .add_collection_with(&ctx, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), RESERVED);
        let error = add_in_txn(&db, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert!(error.ends_with(RESERVED), "{error}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn an_inactive_version_does_not_exempt_its_name() {
    workers::block_on(async {
        let (db, _) = with_commit_from_before().await;
        rewrite(&db, "Commit", None, |definition| {
            definition["IsActive"] = false.into();
        })
        .await;
        let ctx = RequestContext::default();
        let error = db
            .add_collection_with(&ctx, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), RESERVED);
        let error = add_in_txn(&db, COMMIT, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert!(error.ends_with(RESERVED), "{error}");
    })
    .unwrap()
}
