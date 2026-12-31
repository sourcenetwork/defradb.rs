//! Compare a page's encoded boundaries with the storage bytes of the original
//! typed values. A unique partial prefix is not a seek key: its continuation
//! is covered separately by `cursor::composite_index`.
use super::{build_cursor_seek_key, decode_optional};
use crate::document::{document_to_plan_doc, DocumentMapping};
use crate::mapper::{CursorPageInfoFields, OrderCondition, OrderDirection};
use crate::plan::{CursorDirection, CursorNode, ScanNode};
use crate::planner::PlanNode;
use document::{DocID, Document, NormalValue};
use proptest::{prelude::*, test_runner::RngSeed};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, IndexDescription};
use storage::{field_value::encode_field_value, keys::IndexDataStoreKey};

// The last flag describes the stored direction, not the traversal direction.
type Column = (&'static str, FieldKind, NormalValue, bool);

async fn check(columns: &[Column], unique: bool, reverse: bool) {
    let mut collection = CollectionVersion::new("Item", "v1", "items", vec![]);
    collection.root_id = 23;
    let mut index = IndexDescription::new("by_values");
    index.id = 7;
    index.unique = unique;
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    let mut order = Vec::new();
    let mut expected = IndexDataStoreKey::index_prefix(collection.root_id, index.id);
    for (slot, (name, kind, value, descending)) in columns.iter().enumerate() {
        collection.fields.push(FieldDescription::new(
            (slot + 1).to_string(),
            *name,
            kind.clone(),
            CType::LwwRegister,
        ));
        index = index.with_field(*name, *descending);
        mapping.add(slot + 1, *name);
        let direction = if *descending ^ reverse {
            OrderDirection::Desc
        } else {
            OrderDirection::Asc
        };
        order.push(OrderCondition::new(*name, direction));
        expected = encode_field_value(expected, value, *descending).unwrap();
    }
    let needs_id = !unique || columns.iter().any(|(_, _, value, _)| value.is_nil());
    // Equal keys can belong to different rows only when the index includes
    // the document suffix. Both endpoints must keep their own identity.
    let mut row = Document::with_id(DocID::new_v0_from_seed("one"), collection.clone());
    for (name, _, value, _) in columns {
        row.set(*name, value.clone()).unwrap();
    }
    let first = row.id().unwrap().to_string();
    let mut docs = vec![document_to_plan_doc(&row, &mapping).unwrap()];
    if needs_id {
        row.set_id(DocID::new_v0_from_seed("two"));
        docs.push(document_to_plan_doc(&row, &mapping).unwrap());
    }
    let last = row.id().unwrap().to_string();
    let source = ScanNode::new(collection.clone(), mapping).with_docs(docs);
    let fields = CursorPageInfoFields {
        start_cursor: Some("startCursor".into()),
        end_cursor: Some("endCursor".into()),
        ..Default::default()
    };
    let mut page = CursorNode::new(
        Box::new(source),
        CursorDirection::Forward,
        Some(2),
        None,
        None,
        fields,
        order.clone(),
        false,
    );
    page.init().await.unwrap();
    page.start().await.unwrap();
    while page.next().await.unwrap() {}
    let info = page.page_info_data();
    page.close().await.unwrap();
    for (token, id) in [(info.start_cursor, first), (info.end_cursor, last)] {
        let decoded = decode_optional(&token).unwrap().unwrap();
        assert_eq!(decoded.doc_id, id);
        let (key, boundary) = build_cursor_seek_key(&decoded, &order, &collection, &index).unwrap();
        assert_eq!(key, expected, "{columns:?}");
        assert_eq!(boundary, needs_id.then_some(id), "{columns:?}");
    }
}

proptest! {
    // A fixed seed makes the run reproducible. Proptest shrinks failures
    // to the minimal input and prints it alongside the failing assertion.
    #![proptest_config(ProptestConfig { cases: 64, rng_seed: RngSeed::Fixed(0x5eed_0232), ..Default::default() })]
    #[test]
    #[mantra_macros::req_test("defra.cursor.seek")]
    fn full_keys_survive_the_page_token(
        bits in 0_u32..0x7f7f_ffff,
        wide in any::<f64>().prop_filter("only finite doubles", |v| v.is_finite()),
        negative in i64::MIN..0,
        text in ".{0,16}",
        desc in any::<bool>(),
        reverse in any::<bool>(),
        unique in any::<bool>(),
    ) {
        workers::block_on(async {
            for value in [f32::from_bits(bits), f32::from_bits(bits + 1)] {
                check(&[("score", FieldKind::float32(), NormalValue::Float32(value), desc)], unique, reverse).await;
            }
            check(&[("value", FieldKind::float64(), NormalValue::Float64(wide), desc)], unique, reverse).await;
            let label = ("label", FieldKind::string(), NormalValue::String(format!("{text}\"\\,<&>")), !desc);
            let count = ("count", FieldKind::int(), NormalValue::Int(negative), desc);
            check(&[count, label.clone()], unique, reverse).await;
            let missing = ("count", FieldKind::int(), NormalValue::Null, desc);
            check(&[label, missing], true, reverse).await;
        }).unwrap();
    }
}
