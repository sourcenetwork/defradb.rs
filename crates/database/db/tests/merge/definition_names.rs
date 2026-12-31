//! A collection or field a peer's definition block names is named by a GraphQL
//! name, as the author's own definition had to be: any other block is
//! rejected, so the receiver quarantines it and stores no version of it.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::{database::DB, merge::merge_handler::DbMergeHandler};
use defra_core::block::{
    Block, CollectionDefinitionDeltaPayload, CrdtDelta, DAGLink, FieldDefinitionDeltaPayload,
};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use storage::corekv::Key as _;
use storage::RegolithStore;

/// Go's `IntToFieldKind` numeric kind for a nillable string.
const STRING_KIND: u8 = 11;
const NOT_A_NAME: &str = r#"nick } other { _docID"#;

fn node() -> (Arc<DB>, Arc<DefraBlockstore>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    (db, Arc::new(DefraBlockstore::new(store, false)))
}

async fn merge(
    db: &Arc<DB>,
    blockstore: &Arc<DefraBlockstore>,
    block: &Block,
) -> (Cid, MergeOutcome) {
    let cid = block.generate_cid().unwrap();
    let bytes = block.to_dag_cbor().unwrap();
    blockstore.put(&cid, &bytes).await.unwrap();
    let outcome = DbMergeHandler::new(db.clone(), blockstore.clone())
        .handle_block(
            &cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    (cid, outcome)
}

/// A peer's patch of `Agent` that adds a field named `field`.
async fn patch_adding(db: &Arc<DB>, blockstore: &Arc<DefraBlockstore>, field: &str) -> Block {
    let held = db.get_collection("Agent").unwrap().unwrap();
    let previous: Cid = held.schema().version_id.parse().unwrap();
    let field_block = Block::new(
        CrdtDelta::FieldDefinition(
            FieldDefinitionDeltaPayload::new(1)
                .with_name(field)
                .with_scalar_kind(STRING_KIND),
        ),
        vec![],
        vec![],
    );
    let field_cid = field_block.generate_cid().unwrap();
    blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    Block::new(
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(2))),
        vec![previous],
        vec![DAGLink::new(field, field_cid)],
    )
}

async fn holds(db: &Arc<DB>, version_id: &Cid) -> bool {
    db.get_all_collection_versions()
        .await
        .unwrap()
        .iter()
        .any(|version| version.version_id == version_id.to_string())
}

#[test]
fn a_field_that_is_not_a_graphql_name_is_rejected_and_a_name_is_merged() {
    workers::block_on(async {
        let (db, blockstore) = node();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Agent { did: String }",
        )
        .await
        .unwrap();

        let block = patch_adding(&db, &blockstore, "nick").await;
        let (cid, outcome) = merge(&db, &blockstore, &block).await;
        assert_eq!(outcome, MergeOutcome::Merged);
        assert!(holds(&db, &cid).await);

        let block = patch_adding(&db, &blockstore, NOT_A_NAME).await;
        let (cid, outcome) = merge(&db, &blockstore, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert_eq!(reason, schema::name_refusal(NOT_A_NAME))
            }
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(!holds(&db, &cid).await);
    })
    .unwrap();
}

#[test]
fn a_collection_that_is_not_named_by_a_graphql_name_is_rejected_and_a_name_is_merged() {
    workers::block_on(async {
        let (db, blockstore) = node();
        let initial = |name: &str| {
            Block::new(
                CrdtDelta::CollectionDefinition(Box::new(
                    CollectionDefinitionDeltaPayload::new(1).with_name(name),
                )),
                vec![],
                vec![],
            )
        };

        let (cid, outcome) = merge(&db, &blockstore, &initial("Notes")).await;
        assert_eq!(outcome, MergeOutcome::Merged);
        assert!(holds(&db, &cid).await);

        let (cid, outcome) = merge(&db, &blockstore, &initial("Notes } other { _docID")).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert_eq!(reason, schema::name_refusal("Notes } other { _docID"))
            }
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(!holds(&db, &cid).await);
    })
    .unwrap();
}

#[test]
fn a_view_query_that_names_a_non_name_is_rejected_and_names_are_merged() {
    workers::block_on(async {
        let (db, blockstore) = node();
        let view = |inner: serde_json::Value| {
            let query = serde_json::json!({
                "Name": "Orders",
                "Alias": null,
                "Fields": [
                    {"Name": "total", "Alias": null},
                    {"Name": "lines", "Alias": null, "Fields": [inner]},
                ],
            });
            Block::new(
                CrdtDelta::CollectionDefinition(Box::new(
                    CollectionDefinitionDeltaPayload::new(1)
                        .with_name("Lines")
                        .with_query_select(serde_json::to_vec(&query).unwrap()),
                )),
                vec![],
                vec![],
            )
        };

        let (cid, outcome) = merge(
            &db,
            &blockstore,
            &view(serde_json::json!({"Name": "sku", "Alias": "code"})),
        )
        .await;
        assert_eq!(outcome, MergeOutcome::Merged);
        assert!(holds(&db, &cid).await);

        for alias in ["x } other: Orders { total", "a b"] {
            let block = view(serde_json::json!({"Name": "sku", "Alias": alias}));
            let (cid, outcome) = merge(&db, &blockstore, &block).await;
            match outcome {
                MergeOutcome::Rejected { reason } => {
                    assert_eq!(reason, schema::name_refusal(alias))
                }
                other => panic!("expected a rejection, got {other:?}"),
            }
            assert!(!holds(&db, &cid).await);
        }
    })
    .unwrap();
}

/// A store that already holds a name that is not a GraphQL name opens, and a
/// peer's valid definition of the version it holds inherits it: the block is
/// rejected as any other whose version would hold one is, not failed as an
/// error of the database.
#[test]
fn a_definition_that_inherits_a_name_that_is_not_a_graphql_name_is_rejected() {
    workers::block_on(async {
        let (db, blockstore) = node();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Agent { did: String }",
        )
        .await
        .unwrap();
        let mut held = db
            .get_collection("Agent")
            .unwrap()
            .unwrap()
            .schema()
            .clone();
        held.fields.push(schema::FieldDescription::new(
            "99",
            NOT_A_NAME,
            schema::FieldKind::string(),
            schema::CType::LwwRegister,
        ));
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(
                &storage::keys::systemstore::CollectionKey::new(&held.version_id).bytes(),
                &serde_json::to_vec(&held).unwrap(),
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();
        db.reload_cache().await.unwrap();

        let block = patch_adding(&db, &blockstore, "nick").await;
        let (cid, outcome) = merge(&db, &blockstore, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert_eq!(reason, schema::name_refusal(NOT_A_NAME))
            }
            other => panic!("expected a rejection, got {other:?}"),
        }
        assert!(!holds(&db, &cid).await);
    })
    .unwrap();
}
