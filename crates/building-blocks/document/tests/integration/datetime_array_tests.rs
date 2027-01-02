//! A `[DateTime]` / `[DateTime!]` field reads back from storage in the schema's
//! vocabulary, so a whole-document validation accepts it and its index keys
//! stay time keys.

use chrono::{DateTime, FixedOffset};
use document::{Document, NormalValue};
use schema::{CType, CollectionBuilder, FieldDescription, FieldKind, ScalarArrayKind, ScalarKind};
use serde_json::json;

const STAMP: &str = "2024-01-01T00:00:00Z";

fn stamp(value: &str) -> DateTime<FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(value).unwrap()
}

fn time_collection() -> schema::CollectionVersion {
    CollectionBuilder::new("Time", "bafytime")
        .field(FieldDescription::new(
            "1",
            "at",
            FieldKind::ScalarArray(ScalarArrayKind::DateTimeArray),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "2",
            "maybe",
            FieldKind::ScalarArray(ScalarArrayKind::NillableDateTimeArray),
            CType::LwwRegister,
        ))
        .field(FieldDescription::new(
            "3",
            "score",
            FieldKind::Scalar(ScalarKind::Float32),
            CType::LwwRegister,
        ))
        .build()
}

#[test]
fn a_stored_datetime_array_loads_as_times() {
    let collection = time_collection();
    let mut doc = Document::new(collection.clone());
    doc.load(
        "at".to_string(),
        NormalValue::StringArray(vec![STAMP.to_string()]),
    );
    doc.load(
        "maybe".to_string(),
        NormalValue::NillableStringElementArray(vec![None, Some(STAMP.to_string())]),
    );
    assert_eq!(
        doc.get("at"),
        Some(&NormalValue::TimeArray(vec![stamp(STAMP)]))
    );
    assert_eq!(
        doc.get("maybe"),
        Some(&NormalValue::NillableTimeElementArray(vec![
            None,
            Some(stamp(STAMP))
        ]))
    );
}

#[test]
fn a_stored_empty_json_array_loads_as_an_empty_time_array() {
    let collection = time_collection();
    let mut doc = Document::new(collection);
    doc.load("at".to_string(), NormalValue::JsonArray(vec![]));
    assert_eq!(doc.get("at"), Some(&NormalValue::TimeArray(vec![])));
}

#[test]
fn a_stored_null_element_json_array_loads_as_nillable_times() {
    let collection = time_collection();
    let mut doc = Document::new(collection);
    doc.load(
        "maybe".to_string(),
        NormalValue::JsonArray(vec![json!(null), json!(STAMP)]),
    );
    assert_eq!(
        doc.get("maybe"),
        Some(&NormalValue::NillableTimeElementArray(vec![
            None,
            Some(stamp(STAMP))
        ]))
    );
}

#[test]
fn a_non_rfc3339_element_keeps_the_stored_array() {
    let collection = time_collection();
    let mut doc = Document::new(collection);
    let stored = NormalValue::StringArray(vec![STAMP.to_string(), "not a time".to_string()]);
    doc.load("at".to_string(), stored.clone());
    assert_eq!(doc.get("at"), Some(&stored));

    let stored =
        NormalValue::NillableStringElementArray(vec![None, Some("not a time".to_string())]);
    doc.load("maybe".to_string(), stored.clone());
    assert_eq!(doc.get("maybe"), Some(&stored));
}

#[test]
fn a_stored_float32_still_retypes_through_load() {
    let collection = time_collection();
    let mut doc = Document::new(collection);
    doc.load("score".to_string(), NormalValue::Float64(1.2));
    assert_eq!(doc.get("score"), Some(&NormalValue::Float32(1.2)));
}

#[test]
fn a_retyped_time_array_renders_its_shortest_fraction() {
    let collection = time_collection();
    let mut doc = Document::new(collection);
    doc.load(
        "maybe".to_string(),
        NormalValue::NillableStringElementArray(vec![Some("2024-01-01T00:00:00.1Z".to_string())]),
    );
    assert_eq!(
        doc.to_map().unwrap()["maybe"],
        json!(["2024-01-01T00:00:00.1Z"])
    );

    doc.set(
        "at",
        NormalValue::TimeArray(vec![stamp("2024-01-01T00:00:00.100Z")]),
    )
    .unwrap();
    assert_eq!(
        doc.to_map().unwrap()["at"],
        json!(["2024-01-01T00:00:00.1Z"])
    );
}

#[test]
fn a_stored_signed_year_datetime_array_keeps_its_time_type() {
    const SIGNED: &str = "-0001-12-31T23:00:00Z";
    let instant = document::rfc3339::parse_rfc3339_or_signed_year_utc(SIGNED).unwrap();
    let collection = time_collection();
    let mut doc = Document::new(collection);
    doc.load(
        "at".to_string(),
        NormalValue::StringArray(vec![SIGNED.to_string(), STAMP.to_string()]),
    );
    doc.load(
        "maybe".to_string(),
        NormalValue::NillableStringElementArray(vec![None, Some(SIGNED.to_string())]),
    );
    assert_eq!(
        doc.get("at"),
        Some(&NormalValue::TimeArray(vec![instant, stamp(STAMP)]))
    );
    assert_eq!(
        doc.get("maybe"),
        Some(&NormalValue::NillableTimeElementArray(vec![
            None,
            Some(instant)
        ]))
    );
}
