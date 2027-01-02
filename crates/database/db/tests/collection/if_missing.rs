//! `DB::add_collection_with` and `IfExists::KeepSame`: what counts as the same
//! definition.

use std::sync::Arc;

use db::{AddCollectionError, DbTransactionRegistry, DB};
use defra_core::RequestContext;
use query::txn::TransactionRegistry;
use schema::IfExists;
use storage::RegolithStore;

mod race;
mod relation;
mod reserved_name;

fn new_db() -> Arc<DB> {
    Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap())
}

/// Add `sdl`, then add it again only if missing, and return both answers'
/// version IDs.
async fn added_twice(
    db: &Arc<DB>,
    first: &str,
    again: &str,
) -> db::Result<(Vec<String>, Vec<String>)> {
    let ctx = RequestContext::default();
    let ids = |versions: Vec<schema::CollectionVersion>| {
        versions
            .into_iter()
            .map(|v| format!("{}:{}", v.name, v.version_id))
            .collect::<Vec<_>>()
    };
    let created = db.add_collection(&ctx, first).await.unwrap();
    let kept = db
        .add_collection_with(&ctx, again, IfExists::KeepSame)
        .await?;
    Ok((ids(created), ids(kept)))
}

const SAME: &[&str] = &[
    "type Users { name: String age: Int }",
    "type Users { name: String @index(unique: true) points: Int @crdt(type: pncounter) }",
    r#"type Users @index(name: "by_both", includes: [{field: "name"}, {field: "age", direction: DESC}]) { name: String age: Int }"#,
    r#"type Users { name: String @default(value: "anon") active: Boolean @default(value: true) }"#,
    "type Users @branchable { name: String }",
    "type Users { tags: [String] name: String @encryptedIndex }",
    "type Author { name: String books: [Book] } type Book { title: String author: Author }",
    "type Author { name: String book: Book @primary } type Book { title: String author: Author }",
    "type User { boss: User @primary minion: User }",
    "type A { b: B } type B { c: C } type C { a: A }",
    "type Article { body: String @chunk(maxChars: 64) }",
    r#"type Users { name: String name_v: [Float32!] @embedding(fields: ["name"], provider: "ollama", model: "nomic-embed-text", url: "http://localhost:11434/api") }"#,
];

#[test]
fn the_same_sdl_again_is_kept() {
    for sdl in SAME {
        workers::block_on(async {
            let db = new_db();
            let (created, kept) = added_twice(&db, sdl, sdl)
                .await
                .unwrap_or_else(|e| panic!("{sdl}: {e}"));
            assert_eq!(created, kept, "{sdl}");
            let versions = db.list_collections().unwrap();
            assert_eq!(versions.len(), created.len(), "{sdl}");
        })
        .unwrap()
    }
}

const DIFFERENT: &[(&str, &str)] = &[
    ("type Users { name: String }", "type Users { name: String age: Int }"),
    ("type Users { name: String age: Int }", "type Users { name: String }"),
    ("type Users { age: Int }", "type Users { age: Float }"),
    ("type Users { name: String @index }", "type Users { name: String }"),
    ("type Users { name: String @index }", "type Users { name: String @index(unique: true) }"),
    (r#"type Users { name: String @default(value: "a") }"#, r#"type Users { name: String @default(value: "b") }"#),
    ("type Users { n: Int }", "type Users { n: Int @crdt(type: pncounter) }"),
    ("type Users { name: String }", "type Users @branchable { name: String }"),
    ("type Users { name: String }", "type Users { name: String @encryptedIndex }"),
    ("type Article { body: String @chunk(maxChars: 64) }", "type Article { body: String @chunk(maxChars: 128) }"),
    (
        "type Author { name: String books: [Book] } type Book { title: String author: Author }",
        "type Author { name: String age: Int books: [Book] } type Book { title: String author: Author }",
    ),
];

#[test]
fn a_different_definition_fails_and_changes_nothing() {
    for (first, again) in DIFFERENT {
        workers::block_on(async {
            let db = new_db();
            let before = {
                db.add_collection(&RequestContext::default(), first)
                    .await
                    .unwrap();
                db.list_collections().unwrap().len()
            };
            let err = db
                .add_collection_with(&RequestContext::default(), again, IfExists::KeepSame)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    db::Error::AddCollection(AddCollectionError::DefinitionDiffers(_))
                ),
                "{again}: {err:?}"
            );
            assert!(
                err.to_string()
                    .starts_with("collection already exists with a different definition. Name: "),
                "{err}"
            );
            assert_eq!(db.list_collections().unwrap().len(), before, "{again}");
        })
        .unwrap()
    }
}

#[test]
fn the_default_still_refuses_an_existing_collection() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, "type Users { name: String }")
            .await
            .unwrap();
        let err = db
            .add_collection_with(&ctx, "type Users { name: String }", IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "collection already exists. Name: Users");
    })
    .unwrap()
}

/// A collection created while `lBuild` defaulted to 100 stored 100 in its
/// SDL-defined index; its SDL, which omits `lBuild`, still names it.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_collection_is_the_same_as_its_sdl_that_omits_l_build() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        let with = |diskann: &str| {
            format!(
                "type Item {{ embedding: [Float32!] @index(vector: {{dimensions: 4, diskann: {{metric: COSINE{diskann}}}}}) }}"
            )
        };
        let created = db
            .add_collection(&ctx, &with(", lBuild: 100"))
            .await
            .unwrap();
        let kept = db
            .add_collection_with(&ctx, &with(""), IfExists::KeepSame)
            .await
            .unwrap();
        assert_eq!(kept[0].version_id, created[0].version_id);

        // Only `lBuild`'s two defaults compare as one: another parameter is a
        // different definition.
        assert!(db
            .add_collection_with(&ctx, &with(", R: 32"), IfExists::KeepSame)
            .await
            .is_err());
    })
    .unwrap()
}

#[test]
fn a_patched_collection_is_the_same_as_its_current_sdl() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, "type Users { name: String }")
            .await
            .unwrap();
        db.patch_collection(
            &ctx,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let active = db.get_collection("Users").unwrap().unwrap().schema_arc();
        let kept = db
            .add_collection_with(
                &ctx,
                "type Users { name: String age: Int }",
                IfExists::KeepSame,
            )
            .await
            .unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].version_id, active.version_id);

        let book = db
            .add_collection_with(
                &ctx,
                "type Users { name: String age: Int } type Book { title: String owner: Users }",
                IfExists::KeepSame,
            )
            .await
            .unwrap();
        let book = book.iter().find(|c| c.name == "Book").unwrap();
        let owner = book.fields.iter().find(|f| f.name == "owner").unwrap();
        assert_eq!(
            owner.kind.relation_collection_id(),
            Some(active.collection_id.as_str())
        );
    })
    .unwrap()
}

const USERS: &str = "type Users { name: String }";
const PATCHED_USERS: &str = "type Users { name: String age: Int }";

/// A database whose `Users` was patched, so it keeps an ID its current SDL
/// does not parse to.
async fn with_patched_users() -> Arc<DB> {
    let db = new_db();
    let ctx = RequestContext::default();
    db.add_collection(&ctx, USERS).await.unwrap();
    db.patch_collection(
        &ctx,
        r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
        None,
    )
    .await
    .unwrap();
    db
}

/// The stored collection of this name, whose IDs are the hashes of what is
/// stored and whose blocks a peer can ask for by them.
async fn stored_under_its_own_ids(db: &DB, name: &str) -> schema::CollectionVersion {
    let stored = db.get_collection(name).unwrap().unwrap().schema().clone();
    let txn = db.new_txn(true).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    let ids = std::iter::once(&stored.version_id)
        .chain(stored.fields.iter().map(|field| &field.id))
        .filter(|id| !id.is_empty());
    for id in ids {
        let cid = cid::Cid::try_from(id.as_str()).unwrap();
        assert!(
            blockstore.get(&cid.to_bytes()).await.unwrap().is_some(),
            "no block {id} of {name}"
        );
    }
    let _ = txn.discard();
    for field in stored.fields.iter().filter(|field| !field.id.is_empty()) {
        let hashed = schema::generate_field_cid(field).unwrap().to_string();
        assert_eq!(field.id, hashed, "{name}.{}", field.name);
    }
    stored
}

/// Beside a kept collection that was patched, a new one is stored as it is
/// when it is added on its own.
async fn added_beside_is_as_added_alone(rest: &str, names: &[&str]) {
    let ctx = RequestContext::default();
    let alone = with_patched_users().await;
    alone.add_collection(&ctx, rest).await.unwrap();

    let beside = with_patched_users().await;
    beside
        .add_collection_with(&ctx, &format!("{PATCHED_USERS} {rest}"), IfExists::KeepSame)
        .await
        .unwrap();

    for name in names {
        let own = stored_under_its_own_ids(&alone, name).await;
        let added = stored_under_its_own_ids(&beside, name).await;
        assert_eq!(added.collection_id, own.collection_id, "{name}");
        assert_eq!(added.version_id, own.version_id, "{name}");
        assert_eq!(added.fields, own.fields, "{name}");
    }
}

#[test]
fn a_relation_to_a_kept_collection_is_hashed_with_the_id_it_keeps() {
    workers::block_on(added_beside_is_as_added_alone(
        "type Book { title: String owner: Users }",
        &["Book"],
    ))
    .unwrap()
}

#[test]
fn a_chain_behind_a_kept_collection_is_hashed_with_the_ids_it_is_stored_under() {
    workers::block_on(added_beside_is_as_added_alone(
        "type Book { title: String owner: Users } type Review { text: String book: Book }",
        &["Book", "Review"],
    ))
    .unwrap()
}

#[test]
fn a_chain_is_kept_when_its_sdl_is_added_again() {
    workers::block_on(async {
        let db = with_patched_users().await;
        let ctx = RequestContext::default();
        let sdl = format!(
            "{PATCHED_USERS} type Book {{ title: String owner: Users }} \
             type Review {{ text: String book: Book }}"
        );
        let first = db
            .add_collection_with(&ctx, &sdl, IfExists::KeepSame)
            .await
            .unwrap();
        let again = db
            .add_collection_with(&ctx, &sdl, IfExists::KeepSame)
            .await
            .unwrap();
        let ids = |versions: &[schema::CollectionVersion]| {
            versions
                .iter()
                .map(|v| v.version_id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&first), ids(&again));
    })
    .unwrap()
}

#[test]
fn a_relation_to_a_collection_kept_in_a_transaction_is_hashed_with_its_id() {
    workers::block_on(async {
        let ctx = RequestContext::default();
        let book = "type Book { title: String owner: Users }";
        let alone = with_patched_users().await;
        alone.add_collection(&ctx, book).await.unwrap();
        let own = stored_under_its_own_ids(&alone, "Book").await;

        let db = with_patched_users().await;
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&ctx, false).await.unwrap();
        registry
            .add_collection(
                &ctx,
                handle.as_str(),
                &format!("{PATCHED_USERS} {book}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap();
        registry.commit(&handle).await.unwrap();

        let added = stored_under_its_own_ids(&db, "Book").await;
        assert_eq!(added.collection_id, own.collection_id);
        assert_eq!(added.fields, own.fields);
    })
    .unwrap()
}

/// A DiskANN index with codes of 768 bytes over 1,536 dimensions at R 1,024:
/// one insert could stage more than a merge may write, so a new index with
/// these settings is refused. An index created before that rule has them.
const OVER_BOUND: &str = "type Items { embedding: [Float32!] @index(vector: {dimensions: 1536, diskann: {metric: COSINE, R: 1024, m: 768}}) }";
const WITHIN_BOUND: &str = "type Items { embedding: [Float32!] @index(vector: {dimensions: 1536, diskann: {metric: COSINE, R: 1024}}) }";

/// A node whose `Items` collection holds the index of [`OVER_BOUND`], as one
/// that created it before the rule would, reopened.
async fn node_with_an_index_older_than_the_creation_bound(dir: &std::path::Path) -> Arc<DB> {
    use storage::corekv::Key;
    let db = Arc::new(DB::new(RegolithStore::open(dir).unwrap()).unwrap());
    db.add_collection(&RequestContext::default(), WITHIN_BOUND)
        .await
        .unwrap();
    let stored = db
        .get_collection("Items")
        .unwrap()
        .unwrap()
        .schema()
        .clone();
    let mut definition = serde_json::to_value(&stored).unwrap();
    let codes = &mut definition["Indexes"][0]["KindDescription"]["DISKANN"]["M"];
    assert!(
        codes.is_number(),
        "the stored shape of the index changed: {codes}"
    );
    *codes = 768.into();
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &storage::keys::systemstore::CollectionKey::new(&stored.version_id).bytes(),
            &serde_json::to_vec(&definition).unwrap(),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    db.close().await.unwrap();
    drop(db);

    let db = Arc::new(DB::new(RegolithStore::open(dir).unwrap()).unwrap());
    db.load_collections().await.unwrap();
    assert_eq!(
        db.get_collection("Items")
            .unwrap()
            .unwrap()
            .schema()
            .indexes[0]
            .vector()
            .and_then(|vector| vector.diskann)
            .map(|params| params.m),
        Some(768)
    );
    db
}

/// Adding an SDL again keeps what is stored, and a DiskANN index the rule for
/// new indexes would refuse is part of what is stored.
#[test]
fn a_kept_diskann_index_is_not_judged_by_the_creation_bound() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = node_with_an_index_older_than_the_creation_bound(dir.path()).await;
        let ctx = RequestContext::default();
        let kept = db
            .add_collection_with(&ctx, OVER_BOUND, IfExists::KeepSame)
            .await
            .unwrap_or_else(|error| panic!("the stored index was judged again: {error}"));
        assert_eq!(kept.len(), 1);
        assert_eq!(db.list_collections().unwrap().len(), 1);
    })
    .unwrap()
}

/// A legacy index stored at 100 that exceeds today's insert bound is kept by
/// an SDL that omits `lBuild`: the collection matches by value, and the kept
/// index is recognised so it is not judged again by today's creation bound.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_kept_legacy_diskann_index_is_not_judged_by_the_creation_bound() {
    use storage::corekv::Key;
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = node_with_an_index_older_than_the_creation_bound(dir.path()).await;
        // The stored index was created while `lBuild` defaulted to 100.
        let stored = db
            .get_collection("Items")
            .unwrap()
            .unwrap()
            .schema()
            .clone();
        let mut definition = serde_json::to_value(&stored).unwrap();
        definition["Indexes"][0]["KindDescription"]["DISKANN"]["LBuild"] = 100.into();
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(
                &storage::keys::systemstore::CollectionKey::new(&stored.version_id).bytes(),
                &serde_json::to_vec(&definition).unwrap(),
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();
        db.close().await.unwrap();
        drop(db);
        let db = Arc::new(DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap());
        db.load_collections().await.unwrap();

        let ctx = RequestContext::default();
        let kept = db
            .add_collection_with(&ctx, OVER_BOUND, IfExists::KeepSame)
            .await
            .unwrap_or_else(|error| panic!("the kept legacy index was judged again: {error}"));
        assert_eq!(kept.len(), 1);
    })
    .unwrap()
}

/// What an add creates is judged, kept collections or not: a new collection
/// beside the kept one, and a change to the index of the kept one.
#[test]
fn what_an_add_creates_is_still_judged_by_the_creation_bound() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = node_with_an_index_older_than_the_creation_bound(dir.path()).await;
        let ctx = RequestContext::default();
        let beside = format!("{OVER_BOUND} {}", OVER_BOUND.replace("Items", "More"));
        let error = db
            .add_collection_with(&ctx, &beside, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("lower R or m"), "{error}");
        let changed = OVER_BOUND.replace("R: 1024", "R: 1023");
        let error = db
            .add_collection_with(&ctx, &changed, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("lower R or m"), "{error}");
        assert_eq!(db.list_collections().unwrap().len(), 1);
    })
    .unwrap()
}
