//! A changed field's block restates only what the patch changed. A block that
//! omits the field's name or CRDT type must not rewrite them on the replica
//! that applies it by identity.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::{database::DB, merge::merge_handler::DbMergeHandler};
use defra_core::block::{
    Block, CollectionDefinitionDeltaPayload, CrdtDelta, DAGLink, FieldDefinitionDeltaPayload,
};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use schema::CType;
use storage::RegolithStore;

/// Go's `IntToFieldKind` numeric kind for a nillable string.
const STRING_KIND: u8 = 11;

/// A peer's patch: a definition over the held version with one linked field
/// block, merged into `db`.
async fn merge_patch(
    db: &Arc<DB>,
    blockstore: &Arc<DefraBlockstore>,
    field: FieldDefinitionDeltaPayload,
) -> (Cid, MergeOutcome) {
    let held = db.get_collection("Agent").unwrap().unwrap();
    let previous: Cid = held.schema().version_id.parse().expect("a CID version id");
    let held_field = held
        .schema()
        .fields
        .iter()
        .find(|field| field.name == "did")
        .expect("the held field")
        .clone();

    let name = field.name.clone().unwrap_or_else(|| "did".into());
    let field_block = Block::new(
        CrdtDelta::FieldDefinition(field),
        vec![held_field.id.parse().expect("a field definition CID")],
        vec![],
    );
    let field_cid = field_block.generate_cid().unwrap();
    blockstore
        .put(&field_cid, &field_block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let patch = Block::new(
        CrdtDelta::CollectionDefinition(Box::new(CollectionDefinitionDeltaPayload::new(2))),
        vec![previous],
        vec![DAGLink::new(&name, field_cid)],
    );
    let patch_cid = patch.generate_cid().unwrap();
    let bytes = patch.to_dag_cbor().unwrap();
    blockstore.put(&patch_cid, &bytes).await.unwrap();

    let outcome = DbMergeHandler::new(db.clone(), blockstore.clone())
        .handle_block(
            &patch_cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    (patch_cid, outcome)
}

#[test]
#[mantra_macros::req_test("defra.index.fulltext.manage")]
fn a_synced_rename_cannot_shadow_a_local_index() {
    workers::block_on(async {
        let peer = super::blob_pieces::node();
        peer.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Agent {
                    did: String @fulltext
                    code: String @index(name: "__fulltext__:title", unique: true)
                }"#,
            )
            .await
            .unwrap();
        let (refused, outcome) = merge_patch(
            &peer.db,
            &peer.blockstore,
            FieldDefinitionDeltaPayload::new(2).with_name("title"),
        )
        .await;
        assert!(matches!(
            outcome,
            MergeOutcome::Rejected { reason }
                if reason == "index with name already exists. Name: __fulltext__:title"
        ));
        assert!(peer
            .db
            .get_collection_by_version_id_full(&refused.to_string())
            .await
            .unwrap()
            .is_none());

        let (accepted, outcome) = merge_patch(
            &peer.db,
            &peer.blockstore,
            FieldDefinitionDeltaPayload::new(2).with_name("other"),
        )
        .await;
        assert!(matches!(outcome, MergeOutcome::Merged));
        let received = peer
            .db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .find(|version| version.version_id == accepted.to_string())
            .expect("the non-conflicting rename");
        assert_eq!(received.fulltext_indexes[0].field_name, "other");
        assert_eq!(received.indexes[0].name, "__fulltext__:title");
    })
    .unwrap();
}

#[test]
fn a_partial_field_block_keeps_the_name_and_crdt_the_field_holds() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, false));
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Agent { did: String @default(value: "x") }"#,
        )
        .await
        .unwrap();

        // A change that restates neither the name nor the CRDT type.
        let (patch_cid, _) = merge_patch(
            &db,
            &blockstore,
            FieldDefinitionDeltaPayload::new(1).with_scalar_kind(STRING_KIND),
        )
        .await;

        let received = db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .find(|version| version.version_id == patch_cid.to_string())
            .expect("the synced version");
        let did = received
            .fields
            .iter()
            .find(|field| field.name == "did")
            .expect("the changed field");
        assert_eq!(did.name, "did");
        assert_eq!(did.crdt_type, CType::LwwRegister);
        assert_eq!(
            did.default_value,
            Some(serde_json::json!("x")),
            "a member the block omits keeps the value the field holds"
        );
    })
    .unwrap();
}
