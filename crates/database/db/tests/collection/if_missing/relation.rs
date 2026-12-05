//! Collections resubmitted or added beside kept ones without every side of
//! their relations in the SDL.

use super::*;

/// What is stored, and the part of it that is added again.
const SAME_WITHOUT_COUNTERPART: &[(&str, &str)] = &[
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        "type Book { name: String author: Author }",
    ),
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        "type Author { name: String book: Book @primary }",
    ),
    (
        "type Author { name: String book: Book } type Book { name: String author: Author @primary }",
        "type Author { name: String book: Book }",
    ),
    (
        "type Author { name: String book: Book } type Book { name: String author: Author @primary }",
        "type Book { name: String author: Author @primary }",
    ),
    (
        "type Author { name: String books: [Book] } type Book { name: String author: Author }",
        "type Author { name: String books: [Book] }",
    ),
    (
        "type Author { name: String books: [Book] } type Book { name: String author: Author }",
        "type Book { name: String author: Author }",
    ),
    (
        r#"type Author { wrote: Book @primary @relation(name: "wrote") edits: Book @relation(name: "edits") }
           type Book { author: Author @relation(name: "wrote") editor: Author @primary @relation(name: "edits") }"#,
        r#"type Book { author: Author @relation(name: "wrote") editor: Author @primary @relation(name: "edits") }"#,
    ),
    (
        "type A { b: B } type B { c: C } type C { a: A }",
        "type B { c: C }",
    ),
];

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.counterpart")]
fn a_collection_is_the_same_without_the_other_side_of_its_relation() {
    for (first, again) in SAME_WITHOUT_COUNTERPART {
        workers::block_on(async {
            let db = new_db();
            let (created, kept) = added_twice(&db, first, again)
                .await
                .unwrap_or_else(|e| panic!("{again}: {e}"));
            assert!(
                kept.iter().all(|id| created.contains(id)),
                "{again}: {kept:?} of {created:?}"
            );
        })
        .unwrap()
    }
}

/// What is stored, and a part of it that says something else.
const DIFFERENT_WITHOUT_COUNTERPART: &[(&str, &str)] = &[
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        "type Book { name: String author: Author @primary }",
    ),
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        "type Book { name: String author: Author age: Int }",
    ),
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        "type Author { name: String book: Book } type Book { name: String author: Author @primary }",
    ),
    (
        "type Author { name: String book: Book @primary } type Book { name: String author: Author }",
        r#"type Book { name: String author: Author @relation(name: "other") }"#,
    ),
    (
        "type Author { name: String book: Book } type Book { name: String author: Author @primary }",
        "type Author { name: String book: Book @primary }",
    ),
    (
        "type Author { name: String books: [Book] } type Book { name: String author: Author }",
        "type Author { name: String books: Book }",
    ),
    (
        "type Author { name: String books: [Book] } type Book { name: String author: Author }",
        "type Book { name: String author: Author @index(unique: true) }",
    ),
];

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.counterpart")]
fn a_collection_that_says_something_else_differs_without_its_counterpart() {
    for (first, again) in DIFFERENT_WITHOUT_COUNTERPART {
        workers::block_on(async {
            let db = new_db();
            let error = added_twice(&db, first, again)
                .await
                .expect_err(&format!("{again} is not {first}"));
            assert!(
                matches!(
                    error,
                    db::Error::AddCollection(AddCollectionError::DefinitionDiffers(_))
                ),
                "{again}: {error:?}"
            );
        })
        .unwrap()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.counterpart")]
fn a_transaction_keeps_a_collection_without_the_other_side_of_its_relation() {
    for (first, again) in SAME_WITHOUT_COUNTERPART {
        workers::block_on(async {
            let db = new_db();
            let ctx = RequestContext::default();
            db.add_collection(&ctx, first).await.unwrap();
            let registry = DbTransactionRegistry::new(Arc::clone(&db));
            let handle = registry.begin_as(&ctx, false).await.unwrap();
            registry
                .add_collection(&ctx, handle.as_str(), again, IfExists::KeepSame)
                .await
                .unwrap_or_else(|e| panic!("{again}: {e}"));
            registry.commit(&handle).await.unwrap();
        })
        .unwrap()
    }
}

/// `rest`, added beside the kept `stored`, is stored as it is when it is
/// added on its own.
async fn beside_is_as_alone(stored: &str, rest: &str, name: &str) {
    let ctx = RequestContext::default();
    let alone = new_db();
    alone.add_collection(&ctx, stored).await.unwrap();
    alone.add_collection(&ctx, rest).await.unwrap();
    let own = stored_under_its_own_ids(&alone, name).await;

    let beside = new_db();
    beside.add_collection(&ctx, stored).await.unwrap();
    beside
        .add_collection_with(&ctx, &format!("{stored} {rest}"), IfExists::KeepSame)
        .await
        .unwrap();
    let added = stored_under_its_own_ids(&beside, name).await;
    assert_eq!(added.version_id, own.version_id, "{stored} + {rest}");
    assert_eq!(added.collection_id, own.collection_id, "{stored} + {rest}");

    let txn = new_db();
    txn.add_collection(&ctx, stored).await.unwrap();
    let registry = DbTransactionRegistry::new(Arc::clone(&txn));
    let handle = registry.begin_as(&ctx, false).await.unwrap();
    registry
        .add_collection(
            &ctx,
            handle.as_str(),
            &format!("{stored} {rest}"),
            IfExists::KeepSame,
        )
        .await
        .unwrap();
    registry.commit(&handle).await.unwrap();
    let added = stored_under_its_own_ids(&txn, name).await;
    assert_eq!(
        added.version_id, own.version_id,
        "{stored} + {rest} in a transaction"
    );
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.partial")]
fn a_kept_name_that_starts_with_a_new_one_does_not_change_its_identity() {
    workers::block_on(beside_is_as_alone(
        "type AuthorContact { email: String }",
        "type Author { name: String contact: AuthorContact }",
        "Author",
    ))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.partial")]
fn a_kept_target_does_not_change_the_order_new_collections_are_hashed_in() {
    // Beside `Zone`, `Auth` would wait for its target and be hashed after `Author`.
    workers::block_on(beside_is_as_alone(
        "type Zone { label: String }",
        "type Auth { token: String zone: Zone } type Author { name: String }",
        "Auth",
    ))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.partial")]
fn a_bound_relation_to_a_kept_patched_collection_passes_the_binding_checks() {
    workers::block_on(async {
        let author = |fields: &str| {
            format!(r#"type Author @policy(id: "p1", resource: "author") {{ {fields} }}"#)
        };
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, &author("name: String")).await.unwrap();
        db.patch_collection(
            &ctx,
            r#"[{"op":"add","path":"/Author/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();
        let book = r#"type Book @governed(root: "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
            @policy(id: "p1", resource: "book")
            { title: String author: Author @immutable @policy(relation: "author") }"#;

        db.add_collection_with(
            &ctx,
            &format!("{} {book}", author("name: String age: Int")),
            IfExists::KeepSame,
        )
        .await
        .unwrap();
    })
    .unwrap()
}
