//! `@pieces` settings on a `Blob` field: what a definition records, and what a
//! later version may not change.

use schema::definition_validation::{validate_collection_changes, validate_new_collections};
use schema::{
    ensure_piece_settings, ensure_piece_settings_kept, generate_field_cid, is_blob_field,
    piece_settings_errors, CType, CollectionVersion, FieldDescription, FieldKind, PieceSettings,
    ScalarKind, DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_MAX_KIB, DEFAULT_PIECE_MIN_KIB,
};

fn blob_field(settings: Option<PieceSettings>) -> FieldDescription {
    let field = FieldDescription::new("2", "data", FieldKind::blob(), CType::LwwRegister);
    match settings {
        Some(settings) => field.with_pieces(settings),
        None => field,
    }
}

/// A collection of `_docID` and `field`, as the parser builds one version of it.
fn document(field: FieldDescription) -> CollectionVersion {
    CollectionVersion::new(
        "Document",
        "v-document",
        "c-document",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            field,
        ],
    )
}

/// `document(field)` with `added` beside it, as a patch that adds a field.
fn document_with(field: FieldDescription, added: FieldDescription) -> CollectionVersion {
    let mut version = document(field);
    version.fields.push(added);
    version
}

/// The same field under another name, keeping its ID as a rename does.
fn renamed_to(mut field: FieldDescription, name: &str) -> FieldDescription {
    field.name = name.to_string();
    field
}

/// The `@pieces` line of a joined validation message, when it carries one.
fn pieces_line(error: &schema::SchemaError) -> Option<String> {
    error
        .to_string()
        .lines()
        .find(|line| line.contains("@pieces") || line.contains("piece settings"))
        .map(str::to_owned)
}

#[test]
fn a_bare_blob_takes_the_defaults_in_kib() {
    assert_eq!(
        PieceSettings::fastcdc(),
        PieceSettings {
            cutter: "fastcdc".into(),
            version: 1,
            min_kib: DEFAULT_PIECE_MIN_KIB,
            avg_kib: DEFAULT_PIECE_AVG_KIB,
            max_kib: DEFAULT_PIECE_MAX_KIB,
        }
    );
    assert_eq!(
        (
            DEFAULT_PIECE_MIN_KIB,
            DEFAULT_PIECE_AVG_KIB,
            DEFAULT_PIECE_MAX_KIB
        ),
        (64, 128, 512),
    );
}

#[test]
fn the_settings_are_kept_in_kib_and_read_in_bytes() {
    let settings = PieceSettings::fastcdc().with_sizes_kib(32, 64, 128);
    assert_eq!(
        (settings.min_kib, settings.avg_kib, settings.max_kib),
        (32, 64, 128)
    );
    assert_eq!(
        (
            settings.min_bytes(),
            settings.avg_bytes(),
            settings.max_bytes()
        ),
        (32768, 65536, 131072)
    );
}

#[test]
fn pieces_are_listed_in_kib() {
    let field = blob_field(Some(PieceSettings::fastcdc()));
    let listed = serde_json::to_value(&field).unwrap();
    assert_eq!(
        listed["Pieces"],
        serde_json::json!({
            "Cutter": "fastcdc",
            "Version": 1,
            "MinKiB": 64,
            "AvgKiB": 128,
            "MaxKiB": 512,
        })
    );
}

#[test]
fn a_field_that_is_not_a_blob_lists_no_pieces() {
    let listed = serde_json::to_value(blob_field(None)).unwrap();
    assert!(listed.get("Pieces").is_none(), "{listed}");
}

#[test]
fn the_settings_are_part_of_the_field_id() {
    let bare = generate_field_cid(&blob_field(None)).unwrap();
    let small = generate_field_cid(&blob_field(Some(
        PieceSettings::fastcdc().with_sizes_kib(32, 64, 128),
    )))
    .unwrap();
    assert_ne!(
        bare, small,
        "the pieces ride in the field's own block, so they decide its CID"
    );
}

#[test]
fn the_settings_decide_which_kinds_may_carry_them() {
    assert!(is_blob_field(&FieldKind::Scalar(ScalarKind::Blob)));
    assert!(is_blob_field(&FieldKind::Scalar(ScalarKind::NillableBlob)));
    assert!(!is_blob_field(&FieldKind::string()));
}

#[test]
fn sizes_out_of_order_are_refused() {
    let errors = piece_settings_errors(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(64, 32, 128),
    );
    assert_eq!(
        errors,
        vec![schema::PieceSettingsError::OutOfOrder {
            field: "Document.data".into(),
            min_kib: 64,
            avg_kib: 32,
            max_kib: 128,
        }]
    );
    assert_eq!(
        errors[0].to_string(),
        "@pieces sizes must be min <= avg <= max, got 64, 32, 128. Field: Document.data"
    );
}

#[test]
fn an_avg_above_max_is_refused() {
    let errors = piece_settings_errors(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(32, 256, 128),
    );
    assert_eq!(
        errors[0].to_string(),
        "@pieces sizes must be min <= avg <= max, got 32, 256, 128. Field: Document.data"
    );
}

#[test]
fn a_min_below_the_range_is_refused() {
    let errors = piece_settings_errors(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(2, 128, 512),
    );
    assert_eq!(
        errors[0].to_string(),
        "@pieces min must be at least 4 KiB, got 2. Field: Document.data"
    );
}

#[test]
fn a_max_above_the_range_is_refused() {
    let errors = piece_settings_errors(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(64, 128, 8192),
    );
    assert_eq!(
        errors[0].to_string(),
        "@pieces max must be at most 4096 KiB, got 8192. Field: Document.data"
    );
}

#[test]
fn the_edges_of_the_range_pass() {
    assert!(ensure_piece_settings(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(4, 4, 4)
    )
    .is_ok());
    assert!(ensure_piece_settings(
        "Document.data",
        &PieceSettings::fastcdc().with_sizes_kib(64, 128, 4096)
    )
    .is_ok());
}

#[test]
fn the_defaults_follow_the_rules() {
    assert!(ensure_piece_settings("Document.data", &PieceSettings::fastcdc()).is_ok());
}

#[test]
fn a_blob_with_the_defaults_is_a_valid_new_collection() {
    let settings = PieceSettings::fastcdc();
    assert!(ensure_piece_settings("Document.data", &settings).is_ok());
    assert!(validate_new_collections(&[document(blob_field(Some(settings)))]).is_ok());
}

#[test]
fn a_blob_without_settings_is_refused() {
    let err = validate_new_collections(&[document(blob_field(None))]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "@pieces is required on a Blob field. Field: Document.data"
    );
}

#[test]
fn a_cutter_this_build_cannot_run_is_refused() {
    let mut settings = PieceSettings::fastcdc();
    settings.cutter = "no-such-cutter".into();
    settings.version = 99;
    assert_eq!(
        piece_settings_errors("Document.data", &settings)[0].to_string(),
        "@pieces cutter must be fastcdc version 1, got no-such-cutter version 99. Field: \
         Document.data"
    );
    let err = validate_new_collections(&[document(blob_field(Some(settings)))]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "@pieces cutter must be fastcdc version 1, got no-such-cutter version 99. Field: \
         Document.data",
        "a definition no SDL could produce is refused however it arrived"
    );
}

#[test]
fn a_version_this_build_cannot_run_is_refused() {
    let settings = PieceSettings {
        version: 2,
        ..PieceSettings::fastcdc()
    };
    assert_eq!(
        piece_settings_errors("Document.data", &settings)[0].to_string(),
        "@pieces cutter must be fastcdc version 1, got fastcdc version 2. Field: Document.data",
        "the next settings version cuts differently, so it is another cutter"
    );
}

#[test]
fn a_patch_may_not_add_a_blob_without_settings() {
    let added = FieldDescription::new("3", "video", FieldKind::blob(), CType::LwwRegister);
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let err = validate_collection_changes(
        &[before],
        &[document_with(
            blob_field(Some(PieceSettings::fastcdc())),
            added,
        )],
    )
    .unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces is required on a Blob field. Field: Document.video"),
        "a field the SDL never saw is held to its rules too, got: {err}"
    );
}

#[test]
fn a_patch_may_not_add_a_blob_with_bad_sizes() {
    let added = FieldDescription::new("3", "video", FieldKind::blob(), CType::LwwRegister)
        .with_pieces(PieceSettings::fastcdc().with_sizes_kib(512, 128, 64));
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let err = validate_collection_changes(
        &[before],
        &[document_with(
            blob_field(Some(PieceSettings::fastcdc())),
            added,
        )],
    )
    .unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces sizes must be min <= avg <= max, got 512, 128, 64. Field: Document.video"),
        "sizes no SDL accepts are refused in a version a patch makes, got: {err}"
    );
}

#[test]
fn a_patch_that_adds_a_blob_with_settings_passes() {
    let added = FieldDescription::new("3", "video", FieldKind::blob(), CType::LwwRegister)
        .with_pieces(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128));
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    assert!(
        validate_collection_changes(
            &[before],
            &[document_with(
                blob_field(Some(PieceSettings::fastcdc())),
                added,
            )],
        )
        .is_ok(),
        "a Blob a patch adds is fine when its sizes follow the rules"
    );
}

#[test]
fn a_patch_may_not_change_a_string_field_to_a_blob_without_settings() {
    let before = document(FieldDescription::new(
        "2",
        "data",
        FieldKind::string(),
        CType::LwwRegister,
    ));
    let after = document(blob_field(None));
    let err = validate_collection_changes(&[before], &[after]).unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces is required on a Blob field. Field: Document.data"),
        "a String turned Blob gains the @pieces rules even though its settings did not change, \
         got: {err}"
    );
}

#[test]
fn a_patch_may_not_change_a_blob_with_settings_to_a_string() {
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let after = document(
        FieldDescription::new("2", "data", FieldKind::string(), CType::LwwRegister)
            .with_pieces(PieceSettings::fastcdc()),
    );
    let err = validate_collection_changes(&[before], &[after]).unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces is only allowed on a Blob field. Field: Document.data"),
        "a Blob turned String loses the right to carry @pieces, got: {err}"
    );
}

#[test]
fn a_blob_stored_without_settings_does_not_block_a_patch_to_another_field() {
    let stored = document(blob_field(None));
    let added = FieldDescription::new("3", "title", FieldKind::string(), CType::LwwRegister);
    let after = document_with(blob_field(None), added);
    assert!(
        validate_collection_changes(&[stored], &[after]).is_ok(),
        "a Blob an older node stored with no settings holds up nothing it leaves alone"
    );
}

#[test]
fn a_replacement_blob_sharing_a_stored_blobs_name_is_new_and_needs_settings() {
    let stored = document(blob_field(None));
    let replaced = document(FieldDescription::new(
        "3",
        "data",
        FieldKind::blob(),
        CType::LwwRegister,
    ));
    let err = validate_collection_changes(&[stored], &[replaced]).unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces is required on a Blob field. Field: Document.data"),
        "a field whose ID the stored version does not hold is new, got: {err}"
    );
}

#[test]
fn a_new_field_with_no_id_under_a_stored_blobs_name_needs_settings() {
    let stored = document(blob_field(None));
    let replaced = document(FieldDescription::new(
        "",
        "data",
        FieldKind::blob(),
        CType::LwwRegister,
    ));
    let err = validate_collection_changes(&[stored], &[replaced]).unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some("@pieces is required on a Blob field. Field: Document.data"),
        "a field with no ID is new even under a stored field's name, got: {err}"
    );
}

#[test]
fn a_new_id_less_blob_under_a_stored_blobs_name_may_have_its_own_sizes() {
    let stored = document(blob_field(Some(PieceSettings::fastcdc())));
    let replacement = document(
        FieldDescription::new("", "data", FieldKind::blob(), CType::LwwRegister)
            .with_pieces(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
    );
    assert!(
        validate_collection_changes(&[stored], &[replacement]).is_ok(),
        "a next field with no ID is new even under an ID-bearing stored field's name"
    );
}

#[test]
fn a_blob_stored_without_settings_does_not_block_a_patch_to_another_collection() {
    let stored = document(blob_field(None));
    let other_before = CollectionVersion::new(
        "Other",
        "v-other",
        "c-other",
        vec![FieldDescription::new(
            "1",
            "title",
            FieldKind::string(),
            CType::LwwRegister,
        )],
    );
    let mut other_after = other_before.clone();
    other_after.version_id = "v-other-2".to_string();
    other_after.fields.push(FieldDescription::new(
        "2",
        "body",
        FieldKind::string(),
        CType::LwwRegister,
    ));
    assert!(
        validate_collection_changes(&[stored.clone(), other_before], &[stored, other_after])
            .is_ok(),
        "a stored version the patch leaves untouched is not re-checked"
    );
}

#[test]
fn a_new_blob_reusing_a_dropped_blobs_name_may_have_its_own_sizes() {
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let mut replacement = blob_field(Some(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)));
    replacement.id = "3".to_string();
    let after = document(replacement);
    assert!(
        ensure_piece_settings_kept(&before, &after).is_ok(),
        "a field whose ID the stored version does not hold is new, not a resize"
    );
}

#[test]
fn a_new_blob_replacing_an_id_less_field_may_have_its_own_sizes() {
    let stored = document(
        FieldDescription::new("", "data", FieldKind::blob(), CType::LwwRegister)
            .with_pieces(PieceSettings::fastcdc()),
    );
    let replacement = document(
        FieldDescription::new("2", "data", FieldKind::blob(), CType::LwwRegister)
            .with_pieces(PieceSettings::fastcdc().with_sizes_kib(32, 64, 128)),
    );
    assert!(
        validate_collection_changes(&[stored], &[replacement]).is_ok(),
        "a next field with an ID the stored version does not hold is new, even under a stored \
         field's name"
    );
}

#[test]
fn the_sizes_are_matched_by_identity_not_name() {
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let renamed = document(renamed_to(
        blob_field(Some(PieceSettings::fastcdc())),
        "track",
    ));
    assert!(
        ensure_piece_settings_kept(&before, &renamed).is_ok(),
        "a rename of a field that keeps its sizes is not a change of the settings"
    );

    let resized = document(renamed_to(
        blob_field(Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 1024))),
        "track",
    ));
    let err = ensure_piece_settings_kept(&before, &resized).unwrap_err();
    assert_eq!(
        err.to_string(),
        "piece settings cannot change between versions. Collection: Document, Version: v-document, \
         Changed: the @pieces sizes",
        "the field keeps its ID, so it is the same field under another name"
    );
}

#[test]
fn a_rename_cannot_carry_a_size_change_through_a_patch() {
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let after = document(renamed_to(
        blob_field(Some(PieceSettings::fastcdc().with_sizes_kib(64, 128, 1024))),
        "track",
    ));
    let err = validate_collection_changes(&[before], &[after]).unwrap_err();
    assert_eq!(
        pieces_line(&err).as_deref(),
        Some(
            "piece settings cannot change between versions. Collection: Document, Version: \
             v-document, Changed: the @pieces sizes"
        ),
        "a lens carries the values to another name, not the sizes with them, got: {err}"
    );
}

#[test]
fn settings_on_a_field_that_is_not_a_blob_are_refused() {
    let mut string = FieldDescription::new("2", "name", FieldKind::string(), CType::LwwRegister);
    string = string.with_pieces(PieceSettings::fastcdc());
    let err = validate_new_collections(&[document(string)]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "@pieces is only allowed on a Blob field. Field: Document.name"
    );
}

#[test]
fn a_patch_may_not_change_the_sizes() {
    let before = document(blob_field(Some(PieceSettings::fastcdc())));
    let after = document(blob_field(Some(
        PieceSettings::fastcdc().with_sizes_kib(64, 128, 1024),
    )));
    let err = validate_collection_changes(&[before], &[after]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "piece settings cannot change between versions. Collection: Document, Version: v-document, \
         Changed: the @pieces sizes"
    );
}

#[test]
fn a_patch_may_not_add_the_settings() {
    let before = document(blob_field(None));
    let after = document(blob_field(Some(PieceSettings::fastcdc())));
    let err = validate_collection_changes(&[before], &[after]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "piece settings cannot change between versions. Collection: Document, Version: v-document, \
         Changed: the @pieces sizes"
    );
}

#[test]
fn a_patch_that_keeps_the_settings_passes() {
    let settings = PieceSettings::fastcdc();
    let mut after = document(blob_field(Some(settings.clone())));
    after.fields.push(FieldDescription::new(
        "3",
        "title",
        FieldKind::string(),
        CType::LwwRegister,
    ));
    assert!(validate_collection_changes(&[document(blob_field(Some(settings)))], &[after]).is_ok());
}

#[test]
fn the_settings_listed_are_the_kib_the_definition_keeps() {
    let mut version = document(blob_field(Some(
        PieceSettings::fastcdc().with_sizes_kib(32, 64, 128),
    )));
    version.version_id = "v-document".into();
    let listed = version.display().unwrap();
    assert_eq!(
        listed["Fields"][1]["Pieces"],
        serde_json::json!({
            "Cutter": "fastcdc",
            "Version": 1,
            "MinKiB": 32,
            "AvgKiB": 64,
            "MaxKiB": 128,
        })
    );
    assert_eq!(listed["Fields"][1]["Kind"], "Blob");
}
