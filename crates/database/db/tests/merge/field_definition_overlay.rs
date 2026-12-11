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
use defra_core::merge::{BlockMetadata, MergeHandler};
use lens::{LensConfig, LensModule};
use schema::CType;
use storage::RegolithStore;

/// Go's `IntToFieldKind` numeric kind for a nillable string.
const STRING_KIND: u8 = 11;

/// A peer's patch: a definition over the held version with one linked field
/// block, merged into `db`.
async fn merge_patch(
    db: &Arc<DB<RegolithStore>>,
    blockstore: &Arc<DefraBlockstore<RegolithStore>>,
    field: FieldDefinitionDeltaPayload,
) -> Cid {
    let held = db.get_collection("Agent").unwrap().unwrap();
    let previous: Cid = held.schema().version_id.parse().expect("a CID version id");
    let held_field = held
        .schema()
        .fields
        .iter()
        .find(|field| field.name == "did")
        .expect("the held field")
        .clone();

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
        vec![DAGLink::new("did", field_cid)],
    );
    let patch_cid = patch.generate_cid().unwrap();
    let bytes = patch.to_dag_cbor().unwrap();
    blockstore.put(&patch_cid, &bytes).await.unwrap();

    DbMergeHandler::new(db.clone(), blockstore.clone())
        .handle_block(
            &patch_cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    patch_cid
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
        let patch_cid = merge_patch(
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

#[test]
fn a_partial_field_block_clears_a_removed_function_link() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, false));
        let transform = db
            .add_lens(LensConfig::new(
                "",
                "",
                LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ))
            .await
            .unwrap();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &format!(r#"type Agent {{ did: String @function(transform: "{transform}") }}"#),
        )
        .await
        .unwrap();

        let patch_cid = merge_patch(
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
        assert_eq!(did.function, None);
    })
    .unwrap();
}
