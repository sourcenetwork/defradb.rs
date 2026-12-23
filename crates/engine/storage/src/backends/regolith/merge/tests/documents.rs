//! Document values: part operands, their CRDT order and the parts they touch.

use crdt::field::{CounterField, LwwField, TextField};
use crdt::stored::{StoredDocument, StoredField, ValueKind};
use document::NormalValue;
use regolith::MergeOperator;

use crate::corekv::Store;
use crate::merge::{document_parts, DefraMergeOperator};
use crate::RegolithStore;

fn test_collection() -> schema::CollectionVersion {
    (1..=20)
        .fold(
            schema::CollectionBuilder::new("Test", "bafytest"),
            |builder, id| {
                builder.field(schema::FieldDescription::new(
                    id.to_string(),
                    format!("field{id}"),
                    schema::FieldKind::Scalar(schema::ScalarKind::None),
                    schema::CType::LwwRegister,
                ))
            },
        )
        .build()
}

fn field(id: u32, priority: u64, value: NormalValue) -> StoredDocument {
    StoredDocument {
        fields: [(
            id,
            LwwField::stored(format!("field{id}"), priority, &value).unwrap(),
        )]
        .into(),
    }
}

#[test]
fn priorities_ties_and_tombstones_survive_materialization() {
    let base = field(1, 1, NormalValue::Int(10));
    let replacement = field(1, 2, NormalValue::Int(20));
    let tombstone = field(1, 3, NormalValue::Null);
    let stale = field(1, 2, NormalValue::Int(99));
    let operands: Vec<_> = [&replacement, &tombstone, &stale]
        .into_iter()
        .map(|value| document_parts(value).unwrap())
        .collect();
    let bytes = DefraMergeOperator::default()
        .full_merge(
            b"doc",
            Some(&base.encode().unwrap()),
            &operands.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )
        .unwrap();
    let stored = StoredDocument::decode(&bytes).unwrap();
    assert_eq!(stored.fields[&1].priority, 3);
    assert!(stored.fields[&1].value.is_empty());
    assert!(stored
        .materialize(test_collection(), &crdt::Crdts::default())
        .unwrap()
        .get("field1")
        .is_none());
    let a = document_parts(&field(1, 4, NormalValue::String("a".into()))).unwrap();
    let b = document_parts(&field(1, 4, NormalValue::String("b".into()))).unwrap();
    assert_eq!(
        DefraMergeOperator::default().full_merge(b"doc", Some(&bytes), &[&a, &b]),
        DefraMergeOperator::default().full_merge(b"doc", Some(&bytes), &[&b, &a])
    );
}

#[test]
fn document_folds_and_touches_obey_engine_contracts() {
    use regolith::testing::proptest::prelude::*;
    let values = (0u32..4, any::<u64>(), any::<i64>())
        .prop_map(|(id, priority, value)| field(id, priority, NormalValue::Int(value)));
    let operands = values
        .clone()
        .prop_map(|value| document_parts(&value).unwrap());
    let checked = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        values.prop_map(|value| value.encode().unwrap()),
        operands.clone(),
    )
    .unwrap();
    assert!(checked.folds > 0);
    let checked = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        operands,
        regolith::testing::proptest::collection::vec(0u32..5, 0..6),
    )
    .unwrap();
    assert!(checked.folds > 0);
}

/// Parts 0 to 2 are counters of `kind`, part 3 an LWW field; each part keeps
/// one name, as a document value's parts do.
fn mixed_parts(
    kind: ValueKind,
) -> impl regolith::testing::proptest::strategy::Strategy<Value = StoredDocument> + Clone {
    use regolith::testing::proptest::prelude::*;
    parts_with(kind, (-1000i64..1000).prop_map(NormalValue::Int))
}

/// The parts [`mixed_parts`] makes, with their values drawn from `values`.
fn parts_with<V>(
    kind: ValueKind,
    values: V,
) -> impl regolith::testing::proptest::strategy::Strategy<Value = StoredDocument> + Clone
where
    V: regolith::testing::proptest::strategy::Strategy<Value = NormalValue> + Clone,
{
    use regolith::testing::proptest::prelude::*;
    let part = (0u32..4, 1u64..4, values).prop_map(move |(id, priority, value)| {
        let field = if id < 3 {
            CounterField::stored(format!("count{id}"), kind, priority, &value).unwrap()
        } else {
            LwwField::stored(format!("field{id}"), priority, &value).unwrap()
        };
        (id, field)
    });
    regolith::testing::proptest::collection::vec(part, 1..3).prop_map(|parts| StoredDocument {
        fields: parts.into_iter().collect(),
    })
}

/// Integer counter parts fold exactly in any grouping, alone or beside LWW
/// parts, and a folded operand touches exactly the parts its operands touch.
#[test]
fn integer_counter_parts_fold_exactly_and_touch_only_their_parts() {
    let documents = mixed_parts(ValueKind::Int64);
    let operands = {
        use regolith::testing::proptest::prelude::*;
        documents
            .clone()
            .prop_map(|value| document_parts(&value).unwrap())
    };
    let checked = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        regolith::testing::proptest::prelude::Just(b"doc".to_vec()),
        {
            use regolith::testing::proptest::prelude::*;
            documents.prop_map(|value| value.encode().unwrap())
        },
        operands.clone(),
    )
    .unwrap();
    assert!(checked.folds > 0, "integer counter operands must fold");
    let count = |value: i64| {
        document_parts(&StoredDocument {
            fields: [(
                0,
                CounterField::stored(
                    "count0".into(),
                    ValueKind::Int64,
                    1,
                    &NormalValue::Int(value),
                )
                .unwrap(),
            )]
            .into(),
        })
        .unwrap()
    };
    assert_eq!(
        DefraMergeOperator::default().partial_merge(b"doc", &count(i64::MAX), &count(2)),
        Some(count(i64::MIN + 1)),
        "two increments of one counter fold into their wrapping sum"
    );
    let checked = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        regolith::testing::proptest::prelude::Just(b"doc".to_vec()),
        operands,
        regolith::testing::proptest::collection::vec(0u32..5, 0..6),
    )
    .unwrap();
    assert!(checked.folds > 0);
}

/// Floating-point counter parts keep their order: no early fold, and
/// `full_merge` agrees with applying the operands one at a time.
#[test]
fn float_counter_parts_are_not_folded_early() {
    use regolith::testing::proptest::prelude::*;
    for kind in [ValueKind::Float32, ValueKind::Float64] {
        let documents = mixed_parts(kind);
        regolith::testing::check_merge_operator(
            &DefraMergeOperator::default(),
            Just(b"doc".to_vec()),
            documents.clone().prop_map(|value| value.encode().unwrap()),
            documents.prop_map(|value| document_parts(&value).unwrap()),
        )
        .unwrap();
    }
    let float = |value: f64| {
        document_parts(&StoredDocument {
            fields: [(
                0,
                CounterField::stored(
                    "count".into(),
                    ValueKind::Float64,
                    1,
                    &NormalValue::Float64(value),
                )
                .unwrap(),
            )]
            .into(),
        })
        .unwrap()
    };
    assert!(DefraMergeOperator::default()
        .partial_merge(b"doc", &float(1e20), &float(-1e20))
        .is_none());
}

/// A counter part the stored value lacks starts from zero: a negative-zero
/// increment reads back as zero, as it would on a stored zero.
#[test]
fn an_absent_counter_part_starts_from_zero() {
    let increment = document_parts(&StoredDocument {
        fields: [(
            0,
            CounterField::stored(
                "count".into(),
                ValueKind::Float64,
                1,
                &NormalValue::Float64(-0.0),
            )
            .unwrap(),
        )]
        .into(),
    })
    .unwrap();
    let bytes = DefraMergeOperator::default()
        .full_merge(b"doc", None, &[&increment])
        .unwrap();
    let stored = StoredDocument::decode(&bytes).unwrap();
    assert_eq!(stored.fields[&0].value, 0.0f64.to_be_bytes());
}

#[test]
fn disjoint_document_operands_commit_and_projected_reads_validate_only_named_fields() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut seed = store.new_txn(false).await.unwrap();
        seed.set(b"doc", &field(1, 1, NormalValue::Int(10)).encode().unwrap())
            .await
            .unwrap();
        seed.commit().await.unwrap();
        let mut first = store.new_txn(false).await.unwrap();
        let mut second = store.new_txn(false).await.unwrap();
        first.get_parts(b"doc", &[1]).await.unwrap();
        first
            .merge(
                b"doc",
                &document_parts(&field(1, 2, NormalValue::Int(11))).unwrap(),
            )
            .await
            .unwrap();
        second
            .merge(
                b"doc",
                &document_parts(&field(2, 1, NormalValue::Int(22))).unwrap(),
            )
            .await
            .unwrap();
        second.commit().await.unwrap();
        first.commit().await.unwrap();
        let mut stale = store.new_txn(false).await.unwrap();
        stale.get_parts(b"doc", &[1]).await.unwrap();
        let mut update = store.new_txn(false).await.unwrap();
        update
            .merge(
                b"doc",
                &document_parts(&field(1, 3, NormalValue::Int(12))).unwrap(),
            )
            .await
            .unwrap();
        update.commit().await.unwrap();
        stale.set(b"decision", b"old").await.unwrap();
        assert!(stale.commit().await.is_err());
        let reader = store.new_txn(true).await.unwrap();
        let stored = StoredDocument::decode(&reader.get(b"doc").await.unwrap().unwrap()).unwrap();
        let doc = stored
            .materialize(test_collection(), &crdt::Crdts::default())
            .unwrap();
        assert_eq!(doc.get("field1"), Some(&NormalValue::Int(12)));
        assert_eq!(doc.get("field2"), Some(&NormalValue::Int(22)));
    })
    .unwrap()
}

#[test]
fn numeric_document_parts_add_without_adopting_a_stale_mirror() {
    let counter = |value: i64| StoredDocument {
        fields: [(
            7,
            StoredField {
                name: "count".into(),
                kind: ValueKind::Int64,
                priority: 1,
                value: value.to_be_bytes().to_vec(),
            },
        )]
        .into(),
    };
    let bytes = DefraMergeOperator::default()
        .full_merge(
            b"doc",
            Some(&counter(10).encode().unwrap()),
            &[
                &document_parts(&counter(3)).unwrap(),
                &document_parts(&counter(5)).unwrap(),
            ],
        )
        .unwrap();
    assert_eq!(
        StoredDocument::decode(&bytes)
            .unwrap()
            .materialize(test_collection(), &crdt::Crdts::default())
            .unwrap()
            .get("count"),
        Some(&NormalValue::Int(18))
    );
}

#[test]
fn corrupt_encodings_are_refused_without_trusting_lengths() {
    let bytes = field(1, 1, NormalValue::Int(1)).encode().unwrap();
    for end in 0..bytes.len() {
        assert!(StoredDocument::decode(&bytes[..end]).is_none());
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(StoredDocument::decode(&trailing).is_none());
    let mut huge = bytes;
    huge[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(StoredDocument::decode(&huge).is_none());
    assert!(DefraMergeOperator::default().touches(b"doc", b"DM\x01\x05broken", &[1]));
}

#[test]
fn encrypted_document_operands_survive_reopen_and_schema_put_terminates_old_operands() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let options = crate::RegolithStoreOptions::default().with_encryption_key([23; 32]);
        {
            let store = RegolithStore::open_with_options(dir.path(), options.clone()).unwrap();
            let mut seed = store.new_txn(false).await.unwrap();
            seed.set(b"doc", &field(1, 1, NormalValue::Int(10)).encode().unwrap())
                .await
                .unwrap();
            seed.commit().await.unwrap();
            let mut update = store.new_txn(false).await.unwrap();
            update
                .merge(
                    b"doc",
                    &document_parts(&field(1, 2, NormalValue::Int(20))).unwrap(),
                )
                .await
                .unwrap();
            update.commit().await.unwrap();
            store.close().await.unwrap();
        }
        let store = RegolithStore::open_with_options(dir.path(), options).unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        let bytes = txn.get(b"doc").await.unwrap().unwrap();
        let doc = StoredDocument::decode(&bytes)
            .unwrap()
            .materialize(test_collection(), &crdt::Crdts::default())
            .unwrap();
        assert_eq!(
            doc.to_cbor().unwrap(),
            document::Document::from_json_str(r#"{"field1":20}"#, test_collection())
                .unwrap()
                .to_cbor()
                .unwrap()
        );
        txn.merge(
            b"doc",
            &document_parts(&field(1, 3, NormalValue::Int(30))).unwrap(),
        )
        .await
        .unwrap();
        // A version transition replaces both values and ordering metadata.
        txn.set(b"doc", &field(2, 1, NormalValue::Int(40)).encode().unwrap())
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let reader = store.new_txn(true).await.unwrap();
        let doc = StoredDocument::decode(&reader.get(b"doc").await.unwrap().unwrap())
            .unwrap()
            .materialize(test_collection(), &crdt::Crdts::default())
            .unwrap();
        assert_eq!(doc.get("field1"), None);
        assert_eq!(doc.get("field2"), Some(&NormalValue::Int(40)));
    })
    .unwrap()
}

/// Floating-point counter parts beside LWW parts: a fold, where one happens,
/// touches exactly the parts its operands touch.
#[test]
fn float_counter_parts_keep_touches_through_folds() {
    use regolith::testing::proptest::prelude::*;
    for kind in [ValueKind::Float32, ValueKind::Float64] {
        regolith::testing::check_touches(
            &DefraMergeOperator::default(),
            Just(b"doc".to_vec()),
            mixed_parts(kind).prop_map(|value| document_parts(&value).unwrap()),
            regolith::testing::proptest::collection::vec(0u32..5, 0..6),
        )
        .unwrap();
    }
}

/// The half of `touches`'s contract `check_touches` leaves to the caller: a
/// part no operand touches keeps its bytes through `full_merge`, and the
/// operator says the operands leave it alone.
#[test]
fn a_part_no_operand_touches_keeps_its_bytes() {
    use regolith::testing::proptest::collection::vec;
    use regolith::testing::proptest::test_runner::{Config, TestCaseError, TestRunner};

    for kind in [ValueKind::Int64, ValueKind::Float64] {
        let mut runner = TestRunner::new(Config {
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &(mixed_parts(kind), vec(mixed_parts(kind), 1..6)),
                |(base, operands)| {
                    let encoded: Vec<Vec<u8>> = operands
                        .iter()
                        .map(|operand| document_parts(operand).unwrap())
                        .collect();
                    let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
                    let merged = DefraMergeOperator::default()
                        .full_merge(b"doc", Some(&base.encode().unwrap()), &refs)
                        .ok_or_else(|| TestCaseError::fail("the operands must merge"))?;
                    let merged = StoredDocument::decode(&merged)
                        .ok_or_else(|| TestCaseError::fail("the merged value must decode"))?;
                    for (id, field) in &base.fields {
                        if operands
                            .iter()
                            .any(|operand| operand.fields.contains_key(id))
                        {
                            continue;
                        }
                        if encoded.iter().any(|operand| {
                            DefraMergeOperator::default().touches(b"doc", operand, &[*id])
                        }) {
                            return Err(TestCaseError::fail(format!(
                                "an operand without part {id} touches it"
                            )));
                        }
                        if merged.fields.get(id) != Some(field) {
                            return Err(TestCaseError::fail(format!(
                                "part {id} changed though no operand touches it"
                            )));
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
    }
}

/// A one-part operand written from a borrowed part is the operand of the
/// stored document holding that one field.
#[test]
fn a_borrowed_part_writes_the_operand_of_its_document() {
    let counter = CounterField::stored(
        "count".to_owned(),
        ValueKind::Int64,
        4,
        &NormalValue::Int(7),
    )
    .unwrap();
    let part = crdt::stored::Part {
        name: &counter.name,
        kind: counter.kind,
        priority: counter.priority,
        value: &counter.value,
    };
    let whole = StoredDocument {
        fields: [(3, counter.clone())].into(),
    };
    assert_eq!(crate::merge::document_part(3, part), document_parts(&whole));
}

/// Parts 0 and 1 are Text fields, part 2 an LWW field. A Text operand
/// replaces in commit order, so folds keep the later text in any grouping and
/// a folded operand touches exactly the parts its operands touch.
#[test]
fn text_parts_replace_in_commit_order_and_obey_engine_contracts() {
    use regolith::testing::proptest::prelude::*;
    let part = (0u32..3, 1u64..4, "[a-c]{0,3}").prop_map(|(id, priority, text)| {
        let value = NormalValue::String(text);
        let field = if id < 2 {
            TextField::stored(format!("text{id}"), priority, &value).unwrap()
        } else {
            LwwField::stored(format!("field{id}"), priority, &value).unwrap()
        };
        (id, field)
    });
    let documents =
        regolith::testing::proptest::collection::vec(part, 1..3).prop_map(|parts| StoredDocument {
            fields: parts.into_iter().collect(),
        });
    let operands = documents
        .clone()
        .prop_map(|value| document_parts(&value).unwrap());
    let checked = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        documents.prop_map(|value| value.encode().unwrap()),
        operands.clone(),
    )
    .unwrap();
    assert!(checked.folds > 0, "text operands must fold");
    let checked = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        operands,
        regolith::testing::proptest::collection::vec(0u32..4, 0..5),
    )
    .unwrap();
    assert!(checked.folds > 0);

    let text = |priority, value: &str| {
        document_parts(&StoredDocument {
            fields: [(
                0,
                TextField::stored("text0".into(), priority, &NormalValue::String(value.into()))
                    .unwrap(),
            )]
            .into(),
        })
        .unwrap()
    };
    let merged = DefraMergeOperator::default()
        .full_merge(b"doc", None, &[&text(5, "zzz"), &text(2, "abc")])
        .unwrap();
    let stored = StoredDocument::decode(&merged).unwrap();
    assert_eq!(
        stored.fields[&0].materialize(&crdt::Crdts::default()),
        Some(NormalValue::String("abc".into()))
    );
}

/// A Json part on field 7: entries and removes drawn from a few paths and
/// blocks, so operands overlap, remove each other's entries and re-add them.
fn json_part(
) -> impl regolith::testing::proptest::strategy::Strategy<Value = StoredDocument> + Clone {
    use defra_core::json_crdt::{Entry, Frontier, JsonEdit};
    use regolith::testing::proptest::prelude::*;
    let paths = || {
        prop_oneof![
            Just(vec![]),
            Just(vec!["a".to_owned()]),
            Just(vec!["a".to_owned(), "b".to_owned()]),
            Just(vec!["c".to_owned()]),
        ]
    };
    let entry = (paths(), 0u8..4, 0u8..3).prop_map(|(path, block, edit)| Entry {
        path,
        block: vec![block],
        priority: u64::from(block),
        edit: match edit {
            0 => JsonEdit::Set(serde_json::json!(block)),
            1 => JsonEdit::Map,
            _ => JsonEdit::Delete,
        },
        seen: vec![vec![block.saturating_sub(1)]],
    });
    let remove = (paths(), 0u8..4).prop_map(|(path, block)| (path, vec![block]));
    (
        regolith::testing::proptest::collection::vec(remove, 0..3),
        regolith::testing::proptest::collection::vec(entry, 0..3),
    )
        .prop_map(|(removes, entries)| StoredDocument {
            fields: [(
                7,
                StoredField {
                    name: "meta".to_owned(),
                    kind: ValueKind::Json,
                    priority: 1,
                    value: Frontier::new(removes, entries).encode().unwrap(),
                },
            )]
            .into(),
        })
}

#[test]
fn json_parts_compose_exactly_and_touch_only_their_field() {
    use regolith::testing::proptest::strategy::{Just, Strategy};
    let checked = regolith::testing::check_merge_operator(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        json_part().prop_map(|value| {
            let mut settled = StoredDocument::default();
            settled.apply(value, &crdt::Crdts::default()).unwrap();
            settled.encode().unwrap()
        }),
        json_part().prop_map(|value| document_parts(&value).unwrap()),
    )
    .unwrap();
    assert!(checked.folds > 0);
    let checked = regolith::testing::check_touches(
        &DefraMergeOperator::default(),
        Just(b"doc".to_vec()),
        json_part().prop_map(|value| document_parts(&value).unwrap()),
        regolith::testing::proptest::collection::vec(5u32..9, 0..3),
    )
    .unwrap();
    assert!(checked.folds > 0);
}

/// `Collection::put_document_value` rewrites a whole document value on a
/// base it read with `get_parts(key, &[])`, which validates nothing. A blind
/// Json operand that commits in between is still not lost: the put writes the
/// key, a newer version of a written key conflicts at commit, and the retry
/// reads the merged value.
#[test]
fn a_whole_document_put_conflicts_with_a_json_operand_committed_after_its_read() {
    use defra_core::json_crdt::{Entry, Frontier, JsonEdit};
    workers::block_on(async {
        let json = |block: u8| StoredDocument {
            fields: [(
                7,
                StoredField {
                    name: "meta".to_owned(),
                    kind: ValueKind::Json,
                    priority: u64::from(block),
                    value: Frontier::new(
                        Vec::new(),
                        vec![Entry {
                            path: vec![format!("k{block}")],
                            block: vec![block],
                            priority: u64::from(block),
                            edit: JsonEdit::Set(serde_json::json!(block)),
                            seen: Vec::new(),
                        }],
                    )
                    .encode()
                    .unwrap(),
                },
            )]
            .into(),
        };
        let store = RegolithStore::in_memory().unwrap();
        let mut seed = store.new_txn(false).await.unwrap();
        seed.set(b"doc", &json(1).encode().unwrap()).await.unwrap();
        seed.commit().await.unwrap();

        let mut put = store.new_txn(false).await.unwrap();
        let base = put.get_parts(b"doc", &[]).await.unwrap().unwrap();
        let mut merge = store.new_txn(false).await.unwrap();
        merge
            .merge(b"doc", &document_parts(&json(2)).unwrap())
            .await
            .unwrap();
        merge.commit().await.unwrap();
        let mut whole = StoredDocument::decode(&base).unwrap();
        whole.fields.extend(field(1, 2, NormalValue::Int(5)).fields);
        put.set(b"doc", &whole.encode().unwrap()).await.unwrap();
        assert!(put.commit().await.is_err(), "the stale put must conflict");

        let reader = store.new_txn(true).await.unwrap();
        let stored = StoredDocument::decode(&reader.get(b"doc").await.unwrap().unwrap()).unwrap();
        let frontier = Frontier::decode(&stored.fields[&7].value).unwrap();
        assert_eq!(frontier.entries().len(), 2, "the operand survives");
        assert!(!stored.fields.contains_key(&1));
    })
    .unwrap()
}

/// A long chain of operands on one row: the shape a write-heavy row
/// accumulates when compaction has not folded its operands. Folding the
/// operands among themselves before they meet the base must give the value
/// applying them one at a time gives, for a part whose type folds exactly.
#[test]
fn a_long_operand_chain_folds_into_the_base_once_with_the_same_result() {
    use crdt::field::TextField;

    // A Text part is a state type whose merge replaces in commit order, so a
    // chain of them exercises the exact-fold path over many operands.
    let part = |priority, value: &str| StoredDocument {
        fields: [(
            0,
            TextField::stored("text0".into(), priority, &NormalValue::String(value.into()))
                .unwrap(),
        )]
        .into(),
    };
    let base = part(1, "base");
    let chain: Vec<StoredDocument> = (2..=40).map(|priority| part(priority, "x")).collect();
    let operands: Vec<Vec<u8>> = chain
        .iter()
        .map(|operand| document_parts(operand).unwrap())
        .collect();
    let refs: Vec<&[u8]> = operands.iter().map(Vec::as_slice).collect();

    let merged = DefraMergeOperator::default()
        .full_merge(b"doc", Some(&base.encode().unwrap()), &refs)
        .expect("the chain merges");
    let mut one_at_a_time = base.clone();
    for operand in &chain {
        one_at_a_time
            .apply(operand.clone(), &crdt::Crdts::default())
            .unwrap();
    }
    assert_eq!(merged, one_at_a_time.encode().unwrap());

    // With no base yet the operands still land one at a time, as before.
    let without_base = DefraMergeOperator::default()
        .full_merge(b"doc", None, &refs)
        .expect("the chain merges on its own");
    let mut expected = StoredDocument::default();
    for operand in &chain {
        expected
            .apply(operand.clone(), &crdt::Crdts::default())
            .unwrap();
    }
    assert_eq!(without_base, expected.encode().unwrap());

    // A chain whose part type does not fold exactly keeps its order: float
    // counters round, so the operand-first path must not take them. On a
    // base of 1.0, `1e20` then `-1e20` one at a time loses the 1.0 to
    // rounding and gives 0.0; folded first they cancel and give 1.0.
    let float = |value: f64| StoredDocument {
        fields: [(
            0,
            CounterField::stored(
                "count".into(),
                ValueKind::Float64,
                1,
                &NormalValue::Float64(value),
            )
            .unwrap(),
        )]
        .into(),
    };
    let floats: Vec<Vec<u8>> = [1e20, -1e20]
        .iter()
        .map(|value| document_parts(&float(*value)).unwrap())
        .collect();
    let refs: Vec<&[u8]> = floats.iter().map(Vec::as_slice).collect();
    let merged = DefraMergeOperator::default()
        .full_merge(b"doc", Some(&float(1.0).encode().unwrap()), &refs)
        .expect("the float chain merges");
    let mut one_at_a_time = float(1.0);
    for value in [1e20, -1e20] {
        one_at_a_time
            .apply(float(value), &crdt::Crdts::default())
            .unwrap();
    }
    assert_eq!(one_at_a_time.fields[&0].value, 0f64.to_be_bytes());
    assert_eq!(merged, one_at_a_time.encode().unwrap());
}

/// Operands that clash with each other, two IDs under one name, are refused
/// on the operand-first path as applying them one at a time refuses them.
#[test]
fn clashing_operands_are_refused_with_or_without_the_operand_fold() {
    let operands: Vec<Vec<u8>> = [
        field(1, 1, NormalValue::Int(1)),
        StoredDocument {
            fields: [(
                2,
                LwwField::stored("field1".into(), 2, &NormalValue::Int(2)).unwrap(),
            )]
            .into(),
        },
    ]
    .iter()
    .map(|operand| document_parts(operand).unwrap())
    .collect();
    let refs: Vec<&[u8]> = operands.iter().map(Vec::as_slice).collect();
    let base = field(1, 0, NormalValue::Int(0)).encode().unwrap();
    assert_eq!(
        DefraMergeOperator::default().full_merge(b"doc", Some(&base), &refs),
        None
    );
    assert_eq!(
        DefraMergeOperator::default().full_merge(b"doc", None, &refs),
        None
    );
}

/// Differential check of the operand-first path: for any base and any run of
/// operands, `full_merge` gives the bytes applying the operands to the base
/// one at a time gives. Integer counter and LWW parts fold exactly and go on
/// the binary counter, at every run length and shape of the stack; an operand
/// with a float counter does not, lands the stack before it and keeps its
/// order, with values up to `1e20` whose sums round.
#[test]
fn a_binary_counter_operand_fold_applies_like_one_operand_at_a_time() {
    use regolith::testing::proptest::collection::vec;
    use regolith::testing::proptest::prelude::*;
    use regolith::testing::proptest::test_runner::{Config, TestCaseError, TestRunner};

    for kind in [ValueKind::Int64, ValueKind::Float64] {
        let values = if kind == ValueKind::Float64 {
            prop_oneof![
                (-1000i64..1000).prop_map(|value| NormalValue::Float64(value as f64)),
                (-1e20f64..1e20).prop_map(NormalValue::Float64),
            ]
            .boxed()
        } else {
            (-1000i64..1000).prop_map(NormalValue::Int).boxed()
        };
        let parts = parts_with(kind, values);
        let mut runner = TestRunner::new(Config {
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(&(parts.clone(), vec(parts, 2..40)), |(base, operands)| {
                let encoded: Vec<Vec<u8>> = operands
                    .iter()
                    .map(|operand| document_parts(operand).unwrap())
                    .collect();
                let refs: Vec<&[u8]> = encoded.iter().map(Vec::as_slice).collect();
                let merged = DefraMergeOperator::default()
                    .full_merge(b"doc", Some(&base.encode().unwrap()), &refs)
                    .ok_or_else(|| TestCaseError::fail("the operands must merge"))?;
                let mut one_at_a_time = base;
                for operand in operands {
                    one_at_a_time
                        .apply(operand, &crdt::Crdts::default())
                        .ok_or_else(|| TestCaseError::fail("each operand must apply"))?;
                }
                if merged != one_at_a_time.encode().unwrap() {
                    return Err(TestCaseError::fail(
                        "the binary-counter fold changed the merged value",
                    ));
                }
                Ok(())
            })
            .unwrap();
    }
}

/// Runs of exact operands around operands that do not fold exactly: each run
/// lands on the document before the inexact operand applies, so the float
/// sums keep their commit order and the whole read matches applying the
/// operands one at a time.
#[test]
fn exact_runs_around_an_inexact_operand_land_in_commit_order() {
    let count = |value: i64| {
        (
            0u32,
            CounterField::stored(
                "count0".into(),
                ValueKind::Int64,
                1,
                &NormalValue::Int(value),
            )
            .unwrap(),
        )
    };
    let float = |value: f64| {
        (
            1u32,
            CounterField::stored(
                "count1".into(),
                ValueKind::Float64,
                1,
                &NormalValue::Float64(value),
            )
            .unwrap(),
        )
    };
    let lww = |priority: u64, value: i64| {
        (
            2u32,
            LwwField::stored("field2".into(), priority, &NormalValue::Int(value)).unwrap(),
        )
    };
    let base = StoredDocument {
        fields: [count(0), float(1.0), lww(1, 0)].into(),
    };
    // exact, exact, float, exact, exact, float, exact: the stack lands before
    // each float and once more at the end.
    let chain = [
        StoredDocument {
            fields: [count(5), lww(2, 1)].into(),
        },
        StoredDocument {
            fields: [count(7)].into(),
        },
        StoredDocument {
            fields: [float(1e20)].into(),
        },
        StoredDocument {
            fields: [count(-3), lww(3, 2)].into(),
        },
        StoredDocument {
            fields: [count(11)].into(),
        },
        StoredDocument {
            fields: [float(-1e20)].into(),
        },
        StoredDocument {
            fields: [count(13), lww(4, 3)].into(),
        },
    ];
    let operands: Vec<Vec<u8>> = chain
        .iter()
        .map(|operand| document_parts(operand).unwrap())
        .collect();
    let refs: Vec<&[u8]> = operands.iter().map(Vec::as_slice).collect();

    let merged = DefraMergeOperator::default()
        .full_merge(b"doc", Some(&base.encode().unwrap()), &refs)
        .expect("the mixed run merges");
    let mut one_at_a_time = base;
    for operand in chain {
        one_at_a_time
            .apply(operand, &crdt::Crdts::default())
            .unwrap();
    }
    // One at a time, `1.0 + 1e20` rounds the 1.0 away before `-1e20` lands.
    assert_eq!(one_at_a_time.fields[&1].value, 0f64.to_be_bytes());
    assert_eq!(merged, one_at_a_time.encode().unwrap());
}

/// A stored part written before block bytes and state bytes agreed is folded
/// as the value it holds: a legacy null (`f6`) loses an equal-priority tie to
/// a string, exactly as the canonical null does.
#[test]
fn a_legacy_lww_part_yields_to_an_equal_priority_value() {
    let legacy = StoredDocument {
        fields: [(
            1,
            StoredField {
                name: "field1".to_string(),
                kind: ValueKind::Lww,
                priority: 4,
                value: vec![0xf6],
            },
        )]
        .into(),
    };
    let incoming = document_parts(&field(1, 4, NormalValue::String("a".into()))).unwrap();
    let bytes = DefraMergeOperator::default()
        .full_merge(b"doc", Some(&legacy.encode().unwrap()), &[&incoming])
        .unwrap();
    let stored = StoredDocument::decode(&bytes).unwrap();
    let materialized = stored
        .materialize(test_collection(), &crdt::Crdts::default())
        .unwrap();
    assert_eq!(
        materialized.get("field1"),
        Some(&NormalValue::String("a".into())),
        "the equal-priority string wins over a legacy null"
    );
}
