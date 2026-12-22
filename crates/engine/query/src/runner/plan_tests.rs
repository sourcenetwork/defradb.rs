use crate::doc::Doc;
use crate::document::DocumentMapping;
use crate::limits::QueryLimits;
use crate::mapper::Select;

use super::{build_plan, doc_to_json, doc_to_json_owned, ScanSource};

#[test]
#[mantra_macros::req_test("defra.query.simple.large_read_ownership")]
fn owned_document_rendering_is_byte_identical() {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    mapping.add(1, "body");
    mapping.add(2, "_deleted");
    mapping.add(3, "__typename");
    mapping.set_type_name("Blob");
    mapping.add_render_key(0, "_docID");
    mapping.add_render_key(1, "body");
    mapping.add_render_key(1, "body_alias");
    mapping.add_render_key(2, "_deleted");
    mapping.add_render_key(3, "__typename");
    mapping.add_render_key(4, "missing");

    let mut doc = Doc::new(2);
    doc.set_doc_id("doc-1");
    doc.set(1, serde_json::json!("large value"));

    let borrowed = doc_to_json(&doc, &mapping).unwrap();
    let owned = doc_to_json_owned(doc, &mapping).unwrap();
    assert_eq!(
        serde_json::to_vec(&borrowed).unwrap(),
        serde_json::to_vec(&owned).unwrap()
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.large_read_ownership")]
fn owned_rendering_refuses_unrenderable_json_like_borrowed_rendering() {
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "data");
    mapping.add_render_key(0, "data");
    let mut doc = Doc::new(1);
    doc.unrenderable_json = true;

    let borrowed = doc_to_json(&doc, &mapping).unwrap_err().to_string();
    let owned = doc_to_json_owned(doc, &mapping).unwrap_err().to_string();
    assert_eq!(borrowed, document::Error::StoredJsonTooDeep.to_string());
    assert_eq!(owned, borrowed);
}

#[test]
fn a_chunk_collection_is_refused_off_the_planner() {
    let sdl = "type Article { body: String @chunk(maxChars: 64) }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let chunks_col = collections
        .iter()
        .find(|collection| collection.chunk_of.is_some())
        .unwrap();

    let refused = build_plan(
        &Select::new(chunks_col.name.clone()),
        ScanSource::Docs(Vec::new()),
        DocumentMapping::default(),
        chunks_col,
        None,
        None,
        QueryLimits::default(),
    );

    let Err(error) = refused else {
        panic!("a chunk collection must not get a plan here");
    };
    assert!(
        error
            .to_string()
            .contains("must be read through the planner"),
        "{error}"
    );
}

/// A `Float64` target keeps float arithmetic through the plan: in the stated
/// order `[2^62, 1, -2^62]` cancels to 0, and the total still prints as an
/// integer because every value was whole.
#[test]
fn a_float_sum_target_cancels_through_the_plan() {
    let sdl = "type Score { value: Float }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let collection = collections.first().unwrap();
    let mut select = Select::new(collection.name.clone());
    select.fields.push(crate::mapper::Requestable::Aggregate(
        crate::mapper::Aggregate {
            aggregate_type: crate::mapper::AggregateType::Sum,
            targets: vec![crate::mapper::AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("total".to_string()),
        },
    ));
    let target = match &select.fields[0] {
        crate::mapper::Requestable::Aggregate(aggregate) => aggregate.targets[0].clone(),
        _ => unreachable!(),
    };
    assert!(
        crate::plan::aggregate::target_stores_floats(collection, &target),
        "the target is a Float field"
    );
    let mapping = super::build_mapping(&select, collection).unwrap();
    let value_index = mapping.first_index_of_name("value").unwrap();
    let total_index = mapping.try_find_index_from_render_key("total").unwrap();

    let two_pow_62: i64 = 1 << 62;
    let docs: Vec<crate::doc::Doc> = [two_pow_62, 1, -two_pow_62]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let mut doc = crate::doc::Doc::new(mapping.next_index());
            doc.set(0, serde_json::json!(format!("doc{i}")));
            doc.set(value_index, serde_json::json!(value));
            doc
        })
        .collect();

    let mut plan = build_plan(
        &select,
        ScanSource::Docs(docs),
        mapping,
        collection,
        None,
        None,
        QueryLimits::default(),
    )
    .unwrap();

    let value = workers::block_on(async {
        plan.init().await.unwrap();
        plan.start().await.unwrap();
        let mut value = serde_json::Value::Null;
        while plan.next().await.unwrap() {
            value = plan.value().get(total_index).cloned().unwrap_or_default();
        }
        value
    })
    .unwrap();

    assert_eq!(value, serde_json::json!(0));
    assert!(
        value.is_i64(),
        "a whole float total still prints as an integer"
    );
}

/// A `Float` target whose operands include a fraction keeps the float
/// spelling its field had before: `0.5 + 0.5` is `1.0`, not `1`.
#[test]
fn a_fractional_float_sum_prints_as_a_float() {
    let sdl = "type Score { value: Float }";
    let collections = crate::parse_sdl(sdl).unwrap();
    let collection = collections.first().unwrap();
    let mut select = Select::new(collection.name.clone());
    select.fields.push(crate::mapper::Requestable::Aggregate(
        crate::mapper::Aggregate {
            aggregate_type: crate::mapper::AggregateType::Sum,
            targets: vec![crate::mapper::AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("total".to_string()),
        },
    ));
    let mapping = super::build_mapping(&select, collection).unwrap();
    let value_index = mapping.first_index_of_name("value").unwrap();
    let total_index = mapping.try_find_index_from_render_key("total").unwrap();

    let docs: Vec<crate::doc::Doc> = [0.5_f64, 0.5]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let mut doc = crate::doc::Doc::new(mapping.next_index());
            doc.set(0, serde_json::json!(format!("doc{i}")));
            doc.set(value_index, serde_json::json!(value));
            doc
        })
        .collect();

    let mut plan = build_plan(
        &select,
        ScanSource::Docs(docs),
        mapping,
        collection,
        None,
        None,
        QueryLimits::default(),
    )
    .unwrap();

    let value = workers::block_on(async {
        plan.init().await.unwrap();
        plan.start().await.unwrap();
        let mut value = serde_json::Value::Null;
        while plan.next().await.unwrap() {
            value = plan.value().get(total_index).cloned().unwrap_or_default();
        }
        value
    })
    .unwrap();

    assert_eq!(value, serde_json::json!(1.0));
    assert!(!value.is_i64(), "a fractional sum prints as a float");
}
