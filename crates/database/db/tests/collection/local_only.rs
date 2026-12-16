//! Local-only collections keep their definitions out of the P2P blockstore.

use std::sync::Arc;

use db::DB;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
fn local_collection_definition_blocks_are_not_stored() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type LocalUser @local { name: String }",
        )
        .await
        .unwrap();
        let collection = db.get_collection("LocalUser").unwrap().unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let blockstore = txn.blockstore().unwrap();
        let version_cid = cid::Cid::try_from(collection.version_id()).unwrap();
        assert!(!blockstore.has(&version_cid.to_bytes()).await.unwrap());
        for field in collection
            .schema()
            .fields
            .iter()
            .filter(|field| !field.id.is_empty())
        {
            let field_cid = cid::Cid::try_from(field.id.as_str()).unwrap();
            assert!(
                !blockstore.has(&field_cid.to_bytes()).await.unwrap(),
                "local field definition was stored: {}",
                field.name
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
fn local_collection_patches_keep_their_definition_blocks_local() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type LocalUser @local { name: String }",
        )
        .await
        .unwrap();
        db.patch_collection(
            &defra_core::RequestContext::ambient(),
            r#"[{"op":"add","path":"/LocalUser/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();

        let collection = db.get_collection("LocalUser").unwrap().unwrap();
        assert!(collection.schema().is_local);
        assert!(collection
            .schema()
            .fields
            .iter()
            .any(|field| field.name == "age"));

        let txn = db.new_txn(true).await.unwrap();
        let blockstore = txn.blockstore().unwrap();
        let version_cid = cid::Cid::try_from(collection.version_id()).unwrap();
        assert!(!blockstore.has(&version_cid.to_bytes()).await.unwrap());
        for field in collection
            .schema()
            .fields
            .iter()
            .filter(|field| !field.id.is_empty())
        {
            let field_cid = cid::Cid::try_from(field.id.as_str()).unwrap();
            assert!(!blockstore.has(&field_cid.to_bytes()).await.unwrap());
        }
    })
    .unwrap();
}
