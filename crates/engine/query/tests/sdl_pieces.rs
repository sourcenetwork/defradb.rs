//! `@pieces`: how a `Blob` field's content is cut. The sizes are KiB in the
//! SDL, in the definition and in the listing, so one unit is read everywhere.

use query::parse_sdl;
use schema::{
    DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION,
    DEFAULT_PIECE_MAX_KIB, DEFAULT_PIECE_MIN_KIB,
};

fn pieces(sdl: &str) -> schema::PieceSettings {
    parse_sdl(sdl)
        .expect("valid SDL")
        .remove(0)
        .field_by_name("data")
        .expect("the Blob field")
        .pieces
        .clone()
        .expect("the pieces the definition keeps")
}

/// The refusal as the collection API reports it: that caller returns the query
/// error's own message, without the prefix the query layer puts on it, and a
/// typed field type refusal as its lines.
fn refused(sdl: &str) -> String {
    match parse_sdl(sdl) {
        Err(query::QueryError::Parse(message)) => message,
        Err(query::QueryError::UnsupportedFieldType(refusals)) => refusals.to_string(),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_bare_blob_is_given_the_defaults() {
    let settings = pieces("type Document { data: Blob }");
    assert_eq!(settings.cutter, DEFAULT_PIECE_CUTTER);
    assert_eq!(settings.version, DEFAULT_PIECE_CUTTER_VERSION);
    assert_eq!(settings.min_kib, DEFAULT_PIECE_MIN_KIB);
    assert_eq!(settings.avg_kib, DEFAULT_PIECE_AVG_KIB);
    assert_eq!(settings.max_kib, DEFAULT_PIECE_MAX_KIB);
}

#[test]
fn non_null_blobs_take_the_defaults_too() {
    assert_eq!(
        pieces("type Document { data: Blob! }"),
        schema::PieceSettings::fastcdc()
    );
}

#[test]
fn the_sdl_states_kib_and_the_definition_keeps_kib() {
    let settings = pieces("type Document { data: Blob @pieces(min: 32, avg: 64, max: 128) }");
    assert_eq!(
        (settings.min_kib, settings.avg_kib, settings.max_kib),
        (32, 64, 128)
    );
}

#[test]
fn the_settings_are_listed_in_kib() {
    let collections = parse_sdl("type Document { data: Blob @pieces(min: 32, avg: 64, max: 128) }")
        .expect("valid SDL");
    let listed = collections[0].display().unwrap();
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
}

#[test]
fn a_field_that_is_not_a_blob_is_refused() {
    let error = refused("type Document { name: String @pieces(min: 32, avg: 64, max: 128) }");
    assert_eq!(
        error,
        "@pieces is only allowed on a Blob field. Field: Document.name"
    );
}

#[test]
fn an_unknown_argument_is_refused() {
    let error = refused("type Document { data: Blob @pieces(size: 32) }");
    assert!(error.contains("@pieces has no argument size"), "{error}");
}

#[test]
fn a_repeated_directive_is_refused() {
    let error = refused("type Document { data: Blob @pieces @pieces }");
    assert!(error.contains("@pieces can only be used once"), "{error}");
}

#[test]
fn sizes_out_of_order_are_refused() {
    let error = refused("type Document { data: Blob @pieces(min: 128, avg: 64, max: 512) }");
    assert_eq!(
        error,
        "@pieces sizes must be min <= avg <= max, got 128, 64, 512. Field: Document.data"
    );
}

#[test]
fn an_avg_above_the_max_is_refused() {
    let error = refused("type Document { data: Blob @pieces(min: 32, avg: 256, max: 128) }");
    assert_eq!(
        error,
        "@pieces sizes must be min <= avg <= max, got 32, 256, 128. Field: Document.data"
    );
}

#[test]
fn a_min_below_the_range_is_refused() {
    let error = refused("type Document { data: Blob @pieces(min: 2, avg: 128, max: 512) }");
    assert_eq!(
        error,
        "@pieces min must be at least 4 KiB, got 2. Field: Document.data"
    );
}

#[test]
fn a_max_above_the_range_is_refused() {
    let error = refused("type Document { data: Blob @pieces(min: 64, avg: 128, max: 8192) }");
    assert_eq!(
        error,
        "@pieces max must be at most 4096 KiB, got 8192. Field: Document.data"
    );
}

/// A size the directive cannot mean is refused naming the argument and the
/// value, so the mistake is easy to find.
#[test]
fn a_negative_size_is_refused_with_the_value_it_was_given() {
    let error = refused("type Document { data: Blob @pieces(min: -1) }");
    assert_eq!(
        error,
        "@pieces min must be a non-negative 32-bit integer, got -1. Field: Document.data"
    );
}

#[test]
fn the_edges_of_the_range_are_accepted() {
    assert_eq!(
        pieces("type Document { data: Blob @pieces(min: 4, avg: 4, max: 4) }"),
        schema::PieceSettings::fastcdc().with_sizes_kib(4, 4, 4)
    );
    assert_eq!(
        pieces("type Document { data: Blob @pieces(min: 64, avg: 128, max: 4096) }"),
        schema::PieceSettings::fastcdc().with_sizes_kib(64, 128, 4096)
    );
}

#[test]
fn a_blob_records_the_defaults_for_the_sizes_the_sdl_leaves_out() {
    assert_eq!(
        pieces("type Document { data: Blob @pieces(min: 32) }"),
        schema::PieceSettings::fastcdc().with_sizes_kib(
            32,
            DEFAULT_PIECE_AVG_KIB,
            DEFAULT_PIECE_MAX_KIB
        )
    );
    assert_eq!(
        pieces("type Document { data: Blob @pieces(max: 1024) }"),
        schema::PieceSettings::fastcdc().with_sizes_kib(
            DEFAULT_PIECE_MIN_KIB,
            DEFAULT_PIECE_AVG_KIB,
            1024
        )
    );
}
