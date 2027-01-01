//! A `Blob` field's `@pieces` settings are in its identity, since the pieces
//! already cut were cut with them, so a patch may not change them.

use db::DB;
use defra_core::RequestContext;
use schema::PieceSettings;
use std::sync::Arc;
use storage::RegolithStore;

const SDL: &str =
    "type Recording { title: String audio: Blob @pieces(min: 64, avg: 128, max: 512) }";

/// Other sizes on the field the SDL gave them. The field is named rather than
/// indexed, since the version sorts its fields by name after `_docID`.
const CHANGED_SIZES: &str = r#"[{"op":"replace","path":"/Recording/Fields/audio/Pieces","value":{"Cutter":"fastcdc","Version":1,"MinKiB":64,"AvgKiB":128,"MaxKiB":1024}}]"#;

/// A patch that adds a `Blob` field with no settings of its own.
const ADDED_WITHOUT_PIECES: &str = r#"[{"op":"add","path":"/Recording/Fields/-","value":{"Name":"video","Kind":"Blob","Typ":"lww"}}]"#;

/// A patch that adds a `Blob` field with sizes no SDL accepts.
const ADDED_WITH_BAD_SIZES: &str = r#"[{"op":"add","path":"/Recording/Fields/-","value":{"Name":"video","Kind":"Blob","Typ":"lww","Pieces":{"Cutter":"fastcdc","Version":1,"MinKiB":512,"AvgKiB":128,"MaxKiB":64}}}]"#;

/// A patch that adds a `Blob` field with valid sizes of its own.
const ADDED_WITH_PIECES: &str = r#"[{"op":"add","path":"/Recording/Fields/-","value":{"Name":"video","Kind":"Blob","Typ":"lww","Pieces":{"Cutter":"fastcdc","Version":1,"MinKiB":64,"AvgKiB":128,"MaxKiB":512}}}]"#;

fn new_db() -> Arc<DB> {
    Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap())
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_cannot_add_a_blob_without_pieces() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, SDL).await.unwrap();

        let error = db
            .patch_collection(&ctx, ADDED_WITHOUT_PIECES, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("@pieces is required on a Blob field. Field: Recording.video"),
            "a field a patch adds is held to the rules the SDL enforces, got: {error}"
        );
        assert!(
            db.get_collection("Recording")
                .unwrap()
                .unwrap()
                .schema()
                .field_by_name("video")
                .is_none(),
            "the refused field is not stored"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_cannot_add_a_blob_with_bad_sizes() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, SDL).await.unwrap();

        let error = db
            .patch_collection(&ctx, ADDED_WITH_BAD_SIZES, None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains(
                "@pieces sizes must be min <= avg <= max, got 512, 128, 64. Field: Recording.video"
            ),
            "sizes no SDL accepts are refused in a patch, got: {error}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.enforced")]
fn a_patch_may_add_a_blob_with_pieces() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, SDL).await.unwrap();

        db.patch_collection(&ctx, ADDED_WITH_PIECES, None)
            .await
            .unwrap();

        let held = db.get_collection("Recording").unwrap().unwrap();
        let held = held.schema();
        assert_eq!(
            held.field_by_name("video")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 512)),
            "the added field keeps the settings the patch stated"
        );
    })
    .unwrap();
}

/// A patch that drops `audio` and adds a new `Blob` under that name with other
/// sizes. The dropped field's ID goes with it, so the new one is a new field.
const AUDIO_AS_NEW_BLOB: &str = r#"[{"op":"remove","path":"/Recording/Fields/audio"},{"op":"add","path":"/Recording/Fields/1","value":{"Name":"audio","Kind":"Blob","Typ":"lww","Pieces":{"Cutter":"fastcdc","Version":1,"MinKiB":32,"AvgKiB":64,"MaxKiB":128}}}]"#;

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_patch_may_drop_a_blob_and_add_a_new_one_with_the_same_name() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, SDL).await.unwrap();

        db.patch_collection(&ctx, AUDIO_AS_NEW_BLOB, None)
            .await
            .unwrap();

        let held = db.get_collection("Recording").unwrap().unwrap();
        let held = held.schema();
        assert_eq!(
            held.field_by_name("audio")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "a field whose stored ID is gone is new, so it may have its own sizes"
        );
    })
    .unwrap();
}

/// A patch that drops `friend` and adds a `Blob` under that name with its own
/// sizes; the SDL stores `friend` (a self-reference) with no ID.
const FRIEND_AS_BLOB: &str = r#"[{"op":"remove","path":"/Recording/Fields/2"},{"op":"add","path":"/Recording/Fields/2","value":{"Name":"friend","Kind":"Blob","Typ":"lww","Pieces":{"Cutter":"fastcdc","Version":1,"MinKiB":32,"AvgKiB":64,"MaxKiB":128}}}]"#;

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_patch_may_replace_a_self_reference_with_a_blob_of_the_same_name() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, "type Recording { title: String friend: Recording }")
            .await
            .unwrap();

        db.patch_collection(&ctx, FRIEND_AS_BLOB, None)
            .await
            .unwrap();

        let held = db.get_collection("Recording").unwrap().unwrap();
        let held = held.schema();
        assert_eq!(
            held.field_by_name("friend")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
            "a field whose stored ID is empty is replaced, not resized"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_patch_may_not_change_the_sizes() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        let created = db.add_collection(&ctx, SDL).await.unwrap().remove(0);

        let error = db
            .patch_collection(&ctx, CHANGED_SIZES, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "invalid patch: piece settings cannot change between versions. Collection: \
                 Recording, Version: {}, Changed: the @pieces sizes",
                created.version_id
            ),
            "the refusal names the version it would have changed"
        );

        let held = db.get_collection("Recording").unwrap().unwrap();
        let held = held.schema();
        assert_eq!(
            held.field_by_name("audio")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 512)),
            "the field keeps the settings its pieces were cut with"
        );
        assert_eq!(
            held.version_id, created.version_id,
            "no version was made for the refused sizes"
        );
    })
    .unwrap();
}

/// A patch that gives the field other sizes and then another name. The sizes
/// come first only because the operations apply in order.
const RESIZED_THEN_RENAMED: &str = r#"[{"op":"replace","path":"/Recording/Fields/audio/Pieces","value":{"Cutter":"fastcdc","Version":1,"MinKiB":64,"AvgKiB":128,"MaxKiB":1024}},{"op":"replace","path":"/Recording/Fields/audio/Name","value":"track"}]"#;

#[test]
#[mantra_macros::req_test("defra.blob.pieces.immutable")]
fn a_rename_cannot_carry_a_size_change() {
    workers::block_on(async {
        let db = new_db();
        let ctx = RequestContext::default();
        let created = db.add_collection(&ctx, SDL).await.unwrap().remove(0);

        let error = db
            .patch_collection(&ctx, RESIZED_THEN_RENAMED, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("piece settings cannot change between versions"),
            "the field keeps its ID across the rename, so the sizes may not travel with the name, \
             got: {error}"
        );

        let held = db.get_collection("Recording").unwrap().unwrap();
        let held = held.schema();
        assert_eq!(
            held.field_by_name("audio")
                .and_then(|field| field.pieces.clone()),
            Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 512)),
            "the field keeps the settings its pieces were cut with"
        );
        assert_eq!(held.version_id, created.version_id, "no version was made");
    })
    .unwrap();
}
