use std::sync::Arc;

use db::{AutoCommitMutator, BasicTxn, Collection, DbTransactionRegistry, DB};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use schema::{CollectionVersion, FieldDescription, FieldKind, QuerySource};
use storage::RegolithStore;

async fn sole_target(db: &DB, name: &str) -> Document {
    let txn = db.new_txn(true).await.unwrap();
    let rows = db
        .get_collection(name)
        .unwrap()
        .unwrap()
        .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
        .await
        .unwrap();
    let [row] = <[_; 1]>::try_from(rows).unwrap();
    row
}

#[test]
fn removing_a_target_releases_only_its_own_series() {
    workers::block_on(async {
        for full in [false, true] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let ctx = RequestContext::ambient();
            db.add_collection(
                &ctx,
                "type Metric { ts: DateTime value: Int label: String }",
            )
            .await
            .unwrap();
            let source = db.get_collection("Metric").unwrap().unwrap();
            let mut row = Document::new(source.schema_arc());
            row.set("label", NormalValue::String("before".into()))
                .unwrap();
            row.set(
                "ts",
                NormalValue::Time(document::parse_rfc3339("2020-01-01T00:00:00.250Z").unwrap()),
            )
            .unwrap();
            row.set("value", NormalValue::Int(7)).unwrap();
            let writer = AutoCommitMutator::new(db.clone());
            let id = writer.create("Metric", row).await.unwrap().doc_id;
            let registry = DbTransactionRegistry::new(db.clone());
            for name in ["Roll", "Other"] {
                let sdl = format!(
                    r#"type {name} @downsample(interval: "1s", timeField: "ts") {{
                    label: String source_doc_id: String source_height: Int
                    window_start: DateTime window_end: DateTime count: Int sum: Int
                }}"#
                );
                registry
                    .add_view(
                        &ctx,
                        "Metric { label ts value }",
                        &sdl,
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
            }

            let old = sole_target(&db, "Roll").await;
            let other = sole_target(&db, "Other").await;
            let mut changed = writer.get_for_update("Metric", &id).await.unwrap().unwrap();
            changed
                .set("label", NormalValue::String("after".into()))
                .unwrap();
            writer
                .update(
                    "Metric",
                    changed,
                    ["label".to_owned()].into_iter().collect(),
                )
                .await
                .unwrap();

            if full {
                db.truncate_collection_as(&ctx, "Roll", None).await.unwrap();
            } else {
                assert_eq!(
                    db.purge_by_doc_ids("Roll", std::slice::from_ref(old.id().unwrap()), None)
                        .await
                        .unwrap(),
                    1
                );
            }
            db.bootstrap_downsamples(None).await.unwrap();
            let new = sole_target(&db, "Roll").await;
            assert_ne!(new.id(), old.id());
            assert_eq!(new.get("source_doc_id"), old.get("source_doc_id"));
            assert_eq!(new.get("label").unwrap().as_str(), Some("after"));
            assert_eq!(new.get("sum"), Some(&NormalValue::Int(7)));
            assert_eq!(sole_target(&db, "Other").await.id(), other.id());

            // A competing create cannot take either live claim.
            for name in ["Roll", "Other"] {
                let target = db.get_collection(name).unwrap().unwrap();
                let txn = db.new_txn(false).await.unwrap();
                let mut competitor = Document::new(target.schema_arc());
                competitor.set_id(DocID::new_v0_from_seed("competing"));
                competitor
                    .set("source_doc_id", NormalValue::String(id.to_string()))
                    .unwrap();
                assert!(matches!(
                    target
                        .create_with_datastore(&txn.datastore().unwrap(), &competitor, 999)
                        .await,
                    Err(db::Error::Storage(
                        storage::Error::UniqueConstraintViolation
                    ))
                ));
                txn.discard().unwrap();
            }

            // A retained row may no longer be the owner. Put a different
            // winner in the point key before removing that stale row.
            let target = db.get_collection("Roll").unwrap().unwrap();
            let key = format!("/downsample/series/{}/{}", target.resolved_root_id(), id);
            let winner = DocID::new_v0_from_seed("later").to_string();
            let txn = db.new_txn(false).await.unwrap();
            txn.datastore()
                .unwrap()
                .set(key.as_bytes(), winner.as_bytes())
                .await
                .unwrap();
            txn.commit().await.unwrap();
            if full {
                db.truncate_collection_as(&ctx, "Roll", None).await.unwrap();
            } else {
                assert_eq!(
                    db.purge_by_doc_ids("Roll", std::slice::from_ref(new.id().unwrap()), None)
                        .await
                        .unwrap(),
                    1
                );
            }
            let txn = db.new_txn(true).await.unwrap();
            assert_eq!(
                txn.datastore()
                    .unwrap()
                    .get(key.as_bytes())
                    .await
                    .unwrap()
                    .as_deref(),
                Some(winner.as_bytes())
            );
        }
    })
    .unwrap();
}

#[test]
fn concurrent_downsample_series_claims_have_one_winner() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut definition = CollectionVersion::new(
            "Target",
            "v1",
            "target",
            vec![FieldDescription::new(
                "1",
                "source_doc_id",
                FieldKind::string(),
                schema::CType::LwwRegister,
            )],
        );
        definition.root_id = 1;
        definition.downsample_source = Some(QuerySource::new(serde_json::json!({})));
        let collection = Collection::new(definition, crdt::Crdts::default());
        let make_doc = |seed: &str| {
            let mut doc = Document::new(crate::common::schema::open_collection(&["source_doc_id"]));
            doc.set_id(DocID::new_v0_from_seed(seed));
            doc.set("source_doc_id", NormalValue::String("shared-series".into()))
                .unwrap();
            doc
        };
        let first = BasicTxn::new(&store, 1, false).await.unwrap();
        let second = BasicTxn::new(&store, 2, false).await.unwrap();
        collection
            .create_with_datastore(&first.datastore(), &make_doc("first"), 1)
            .await
            .unwrap();
        collection
            .create_with_datastore(&second.datastore(), &make_doc("second"), 2)
            .await
            .unwrap();
        first.commit().await.unwrap();
        assert!(second.commit().await.is_err());
        let retry = BasicTxn::new(&store, 3, false).await.unwrap();
        assert!(matches!(
            collection
                .create_with_datastore(&retry.datastore(), &make_doc("second"), 2)
                .await,
            Err(db::Error::Storage(
                storage::Error::UniqueConstraintViolation
            ))
        ));
        retry.discard().unwrap();
    })
    .unwrap()
}
