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

// Each column supplies one value per row and the stored direction, not the traversal direction.
type Column<const N: usize> = (&'static str, FieldKind, [NormalValue; N], bool);

struct Boundary {
    id: String,
    key: Vec<u8>,
    needs_id: bool,
}

async fn check<const N: usize>(columns: &[Column<N>], unique: bool, reverse: bool) {
    let mut collection = CollectionVersion::new("Item", "v1", "items", vec![]);
    collection.root_id = 23;
    let mut index = IndexDescription::new("by_values");
    index.id = 7;
    index.unique = unique;
    let mut mapping = DocumentMapping::new();
    mapping.add(0, "_docID");
    let mut order = Vec::new();
    for (slot, (name, kind, _, descending)) in columns.iter().enumerate() {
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
    }
    let endpoint = |seed, slot: usize| {
        let mut row = Document::with_id(DocID::new_v0_from_seed(seed), collection.clone());
        let mut key = IndexDataStoreKey::index_prefix(collection.root_id, index.id);
        let mut needs_id = !unique;
        for (name, _, values, descending) in columns {
            let value = &values[slot];
            row.set(*name, value.clone()).unwrap();
            key = encode_field_value(key, value, *descending).unwrap();
            needs_id |= value.is_nil();
        }
        let id = row.id().unwrap().to_string();
        let doc = document_to_plan_doc(&row, &mapping).unwrap();
        (doc, Boundary { id, key, needs_id })
    };
    let (doc, first) = endpoint("one", 0);
    let mut docs = vec![doc];
    // Repeat a single key only when the short-ID suffix distinguishes the rows.
    let last = if N == 2 || first.needs_id {
        let (doc, last) = endpoint("two", N - 1);
        docs.push(doc);
        Some(last)
    } else {
        None
    };
    let last = last.as_ref().unwrap_or(&first);
    if N == 2 {
        assert_ne!(first.key, last.key, "{columns:?}");
    }
    // ScanNode emits its input as supplied. Model the index scan, including
    // reversal of the short-ID tie break when the field bytes match.
    let mut endpoints = [&first, last];
    if (first.key > last.key) ^ reverse {
        docs.reverse();
        endpoints.reverse();
    }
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
    for (token, expected) in [info.start_cursor, info.end_cursor]
        .into_iter()
        .zip(endpoints)
    {
        let decoded = decode_optional(&token).unwrap().unwrap();
        assert_eq!(decoded.doc_id, expected.id);
        let (key, boundary) = build_cursor_seek_key(&decoded, &order, &collection, &index).unwrap();
        assert_eq!(key, expected.key, "{columns:?}");
        assert_eq!(
            boundary.as_ref(),
            expected.needs_id.then_some(&expected.id),
            "{columns:?}"
        );
    }
}

proptest! {
    // A fixed seed makes the run reproducible. Proptest shrinks failures
    // to the minimal input and prints it alongside the failing assertion.
    #![proptest_config(ProptestConfig { cases: 64, rng_seed: RngSeed::Fixed(0x5eed_0232), ..Default::default() })]
    #[test]
    #[mantra_macros::req_test("defra.cursor.seek")]
    fn full_keys_survive_the_page_token(
        bits in prop_oneof![0_u32..0x7f7f_ffff, 0x8000_0000_u32..0xff7f_ffff],
        wide in any::<f64>().prop_filter("only finite doubles", |v| v.is_finite()),
        count in any::<i64>(),
        seconds in -2_208_988_800_i64..4_102_444_800,
        nanos in 0_u32..999_999_999,
        text in ".{0,16}",
        desc in any::<bool>(),
        reverse in any::<bool>(),
        unique in any::<bool>(),
    ) {
        workers::block_on(async {
            for value in [f32::from_bits(bits), f32::from_bits(bits + 1)] {
                check(&[("score", FieldKind::float32(), [NormalValue::Float32(value)], desc)], unique, reverse).await;
            }
            check(&[("value", FieldKind::float64(), [NormalValue::Float64(wide)], desc)], unique, reverse).await;
            let label = ("label", FieldKind::string(), [NormalValue::String(format!("{text}\"\\,<&>"))], !desc);
            let count = ("count", FieldKind::int(), [NormalValue::Int(count)], desc);
            check(&[count, label.clone()], unique, reverse).await;
            let missing = ("count", FieldKind::int(), [NormalValue::Null], desc);
            check(&[label, missing], true, reverse).await;

            let stamps = [nanos, nanos + 1].map(|ns| {
                NormalValue::Time(chrono::DateTime::from_timestamp(seconds, ns).unwrap().fixed_offset())
            });
            check(&[
                ("stamp", FieldKind::datetime(), stamps, desc),
                ("enabled", FieldKind::bool(), [false, true].map(NormalValue::Bool), !desc),
            ], false, reverse).await;
        }).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn full_keys_survive_the_page_token_at_numeric_limits() {
    workers::block_on(async {
        let tiny = f32::from_bits(1);
        for value in [f32::MIN, -tiny, -0.0, 0.0, tiny, f32::MAX] {
            check(
                &[(
                    "score",
                    FieldKind::float32(),
                    [NormalValue::Float32(value)],
                    false,
                )],
                false,
                false,
            )
            .await;
        }
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            check(
                &[("count", FieldKind::int(), [NormalValue::Int(value)], true)],
                false,
                false,
            )
            .await;
        }
    })
    .unwrap();
}
