//! `DB::add_collection_with` and `IfExists::KeepSame`: what counts as the same
//! definition.

use db::AddCollectionError as Error;
use db::DB;
use defra_core::RequestContext;
use schema::IfExists;
use storage::RegolithStore;

fn new_db() -> DB<RegolithStore> {
    DB::new(RegolithStore::in_memory().unwrap()).unwrap()
}

/// Add `sdl`, then add it again only if missing, and return both answers'
/// version IDs.
async fn added_twice(
    db: &DB<RegolithStore>,
    first: &str,
    again: &str,
) -> Result<(Vec<String>, Vec<String>), Error> {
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
                matches!(err, Error::DefinitionDiffers(_)),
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
