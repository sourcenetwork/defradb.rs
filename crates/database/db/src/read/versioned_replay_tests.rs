use super::*;
use defra_core::block_delta::CounterDeltaPayload;
use document::NormalValue;
use schema::FieldDescription;

fn counters(kind: FieldKind) -> Arc<CollectionVersion> {
    Arc::new(CollectionVersion::new(
        "Counters",
        "v1",
        "col-counters",
        vec![FieldDescription::new("1", "score", kind, CType::PnCounter)],
    ))
}

fn increments<T>(values: &[T]) -> Vec<(Cid, Block)>
where
    T: serde::Serialize,
{
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let mut data = Vec::new();
            ciborium::into_writer(value, &mut data).unwrap();
            let block = Block::new(
                CrdtDelta::Counter(CounterDeltaPayload {
                    field_name: "score".into(),
                    priority: index as u64 + 1,
                    nonce: index as i64,
                    collection_version_id: "v1".into(),
                    data,
                }),
                Vec::new(),
                Vec::new(),
            );
            (block.generate_cid().unwrap(), block)
        })
        .collect()
}

fn replayed(collection: &Arc<CollectionVersion>, blocks: &[(Cid, Block)]) -> NormalValue {
    let doc_id = "bae-0000";
    replay_deltas(
        &crdt::Crdts::default(),
        collection,
        blocks,
        doc_id,
        None,
        &|_| false,
    )
    .unwrap()
    .get("score")
    .cloned()
    .unwrap()
}

#[test]
fn historical_lww_replay_keeps_readable_legacy_values_and_skips_trailing_data() {
    for (kind, data, invalid, expected) in [
        (
            FieldKind::json(),
            vec![0xf5],
            vec![0x81, 0xf9, 0x7e, 0],
            NormalValue::Bool(true),
        ),
        (
            FieldKind::ScalarArray(schema::ScalarArrayKind::NillableFloat64Array),
            vec![0x81, 0xf9, 0x3c, 0],
            vec![0x82, 0xf6, 0xf9, 0x7e, 0],
            NormalValue::Float64Array(vec![1.0]),
        ),
        (
            FieldKind::float64(),
            vec![0x42, 1, 2],
            vec![0xf6, 0x01],
            NormalValue::Bytes(vec![1, 2]),
        ),
        (
            FieldKind::blob(),
            vec![0x81, 0x19, 1, 0x2c],
            vec![0xf6, 0x01],
            NormalValue::IntArray(vec![300]),
        ),
    ] {
        let collection = Arc::new(CollectionVersion::new(
            "Scores",
            "v1",
            "col-scores",
            vec![FieldDescription::new(
                "1",
                "score",
                kind,
                CType::LwwRegister,
            )],
        ));
        let blocks = [data, invalid]
            .into_iter()
            .enumerate()
            .map(|(i, data)| {
                let block = Block::new(
                    CrdtDelta::Lww(defra_core::block_delta::LwwDeltaPayload {
                        field_name: "score".into(),
                        priority: i as u64 + 1,
                        collection_version_id: "v1".into(),
                        data,
                    }),
                    Vec::new(),
                    Vec::new(),
                );
                (block.generate_cid().unwrap(), block)
            })
            .collect::<Vec<_>>();
        assert_eq!(replayed(&collection, &blocks), expected);
    }
}

/// Go adds counter increments with `+`, which wraps on overflow; a replay
/// once saturated, so a historical read disagreed with the live value.
#[test]
fn an_integer_counter_replay_wraps_as_go_does() {
    let blocks = increments(&[i64::MAX, 1]);
    assert_eq!(
        replayed(&counters(FieldKind::int()), &blocks),
        NormalValue::Int(i64::MIN)
    );
}

/// A Float32 counter adds at `f32` precision and reads back as the stored
/// value reads, the same in a replay as in a live merge.
#[test]
fn a_float32_counter_replay_reads_as_the_stored_value() {
    let blocks = increments(&[0.1f32, 0.1, 0.1]);
    let sum = 0.1f32 + 0.1f32 + 0.1f32;
    assert_eq!(
        replayed(&counters(FieldKind::float32()), &blocks),
        NormalValue::Float32(sum)
    );
}

/// A counter block on a field declared LWW is skipped, as a live merge refuses
/// it: the field keeps its LWW value, or stays absent without one.
#[test]
fn a_counter_block_on_an_lww_field_is_skipped_in_a_replay() {
    let collection = Arc::new(CollectionVersion::new(
        "Counters",
        "v1",
        "col-counters",
        vec![FieldDescription::new(
            "1",
            "score",
            FieldKind::int(),
            CType::LwwRegister,
        )],
    ));
    let mut data = Vec::new();
    ciborium::into_writer(&7_i64, &mut data).unwrap();
    let set = Block::new(
        CrdtDelta::Lww(defra_core::block_delta::LwwDeltaPayload {
            field_name: "score".into(),
            priority: 1,
            collection_version_id: "v1".into(),
            data,
        }),
        Vec::new(),
        Vec::new(),
    );
    let set = (set.generate_cid().unwrap(), set);
    let increment = increments(&[5_i64]).remove(0);

    let alone = replay_deltas(
        &crdt::Crdts::default(),
        &collection,
        std::slice::from_ref(&increment),
        "bae-0000",
        None,
        &|_| false,
    )
    .unwrap();
    assert_eq!(alone.get("score"), None);
    assert_eq!(
        replayed(&collection, &[set, increment]),
        NormalValue::Int(7)
    );
}

/// A Text block that does not decode fails the read with its decode error;
/// skipping it would leave its child without a parent version.
#[test]
fn an_undecodable_text_block_fails_the_replay_with_its_error() {
    let collection = Arc::new(CollectionVersion::new(
        "Notes",
        "v1",
        "col-notes",
        vec![FieldDescription::new(
            "1",
            "body",
            FieldKind::string(),
            CType::Text,
        )],
    ));
    let text = |priority, data, heads| {
        let block = Block::new(
            CrdtDelta::Text(defra_core::block_delta::TextDeltaPayload {
                field_name: "body".into(),
                priority,
                collection_version_id: "v1".into(),
                data,
            }),
            heads,
            Vec::new(),
        );
        (block.generate_cid().unwrap(), block)
    };
    let broken = text(1, vec![0xff], Vec::new());
    let edits = defra_core::TextEdits {
        ops: defra_core::TextOp::diff("", "a"),
        len: 1,
    };
    let child = text(2, edits.encode().unwrap(), vec![broken.0]);

    let error = replay_deltas(
        &crdt::Crdts::default(),
        &collection,
        &[broken.clone(), child],
        "bae-0000",
        None,
        &|_| false,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains(&broken.0.to_string()), "{error}");
    assert!(error.contains("text ops"), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_published_legacy_json_set_replays_through_a_later_delete() {
    use defra_core::block_delta::JsonDeltaPayload;
    use defra_core::json_crdt::{self, JsonEdit, JsonOp, MAX_JSON_PATH_DEPTH};
    use serde_json::json;
    use storage::corekv::Key as _;

    workers::block_on(async {
        let collection = Arc::new(CollectionVersion::new(
            "Notes",
            "v1",
            "col-notes",
            vec![FieldDescription::new(
                "1",
                "meta",
                FieldKind::json(),
                CType::Json,
            )],
        ));
        let field_block = |priority, data, heads| {
            let block = Block::new(
                CrdtDelta::Json(JsonDeltaPayload {
                    field_name: "meta".into(),
                    priority,
                    collection_version_id: "v1".into(),
                    data,
                }),
                heads,
                Vec::new(),
            );
            (block.generate_cid().unwrap(), block)
        };
        let value = json!({"a": 1});
        let root = field_block(
            1,
            json_crdt::encode_ops(&json_crdt::diff(None, Some(&value))).unwrap(),
            Vec::new(),
        );
        let mut bytes = Vec::new();
        ciborium::into_writer(
            &json!({
                "nonce": 1,
                "ops": [JsonOp {
                    path: (0..=MAX_JSON_PATH_DEPTH).map(|i| format!("missing{i}")).collect(),
                    edit: JsonEdit::Set(json!(9)),
                }],
            }),
            &mut bytes,
        )
        .unwrap();
        let set = field_block(2, bytes, vec![root.0]);
        let delete = field_block(
            3,
            json_crdt::encode_write(
                2,
                &[JsonOp {
                    path: vec!["missing0".into()],
                    edit: JsonEdit::Delete,
                }],
            )
            .unwrap(),
            vec![set.0],
        );
        let db = crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let doc_id = document::DocID::new_v0(root.0).to_string();
        crate::docid::map::set_doc_id_mapping(&txn.systemstore().unwrap(), 7, 1, &doc_id)
            .await
            .unwrap();
        crate::docid::map::set_block_doc_id_mapping(
            &txn.systemstore().unwrap(),
            &set.0.to_string(),
            &doc_id,
        )
        .await
        .unwrap();
        txn.headstore()
            .unwrap()
            .set(
                &storage::keys::HeadstorePriorityKey::new(1, 2, set.0).bytes(),
                crate::block::heads::document::PUBLISHED,
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let history = [root, set, delete];
        assert!(
            replay_deltas(txn.crdts(), &collection, &history, &doc_id, None, &|_| {
                false
            })
            .is_err()
        );
        let before = replay_document(&txn, &collection, &history[..2], &doc_id, None)
            .await
            .unwrap();
        assert!(matches!(
            before.get("meta"),
            Some(NormalValue::UnrenderableJson(_))
        ));
        let replayed = replay_document(&txn, &collection, &history, &doc_id, None)
            .await
            .unwrap();
        assert_eq!(replayed.get("meta"), Some(&NormalValue::Json(value)));
    })
    .unwrap();
}

#[test]
fn proof_history_replay_uses_binary_cid_winner_with_or_without_checkpoint() {
    use crate::block::compaction::{LwwCheckpointField, LwwCheckpointHead};
    use defra_core::{BlockCidProfile, LwwDeltaPayload};

    let mut schema = CollectionVersion::new(
        "Entry",
        "v1",
        "col-entry",
        vec![FieldDescription::new(
            "1",
            "title",
            FieldKind::string(),
            CType::LwwRegister,
        )],
    );
    schema.proof_history = true;
    let schema = Arc::new(schema);
    let make = |value: &[u8]| {
        let block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "title".into(),
                priority: 2,
                collection_version_id: "v1".into(),
                data: value.to_vec(),
            }),
            vec![],
            vec![],
        );
        (
            block
                .generate_cid_with_profile(BlockCidProfile::Blake2s256)
                .unwrap(),
            block,
        )
    };
    let low_cid = make(b"bzz");
    let (high_cid, winner_value) = (0..100)
        .find_map(|i| {
            let value = format!("{i:02}");
            let bytes = [0x62, value.as_bytes()[0], value.as_bytes()[1]];
            let candidate = make(&bytes);
            (candidate.0.to_bytes() > low_cid.0.to_bytes()).then_some((candidate, value))
        })
        .unwrap();
    let crdts = crdt::Crdts::default();
    let cut = BlockCidProfile::Blake2s256.cid(b"checkpoint cut").unwrap();
    let seed = LwwCheckpointSnapshot {
        cut,
        document_id: "bae-0000".into(),
        collection_version: "v1".into(),
        deleted: false,
        fields: [(
            "title".into(),
            LwwCheckpointField {
                priority: 2,
                value: b"bzz".to_vec(),
                winner: Some(low_cid.0),
            },
        )]
        .into(),
        heads: vec![LwwCheckpointHead {
            field: "C".into(),
            cid: cut,
            priority: 1,
        }],
    };
    let expected = NormalValue::String(winner_value);
    for (blocks, seed) in [
        (vec![low_cid, high_cid.clone()], None),
        (vec![high_cid], Some(&seed)),
    ] {
        let doc = replay_deltas(&crdts, &schema, &blocks, "bae-0000", seed, &|_| false).unwrap();
        assert_eq!(doc.get("title"), Some(&expected));
    }
}
