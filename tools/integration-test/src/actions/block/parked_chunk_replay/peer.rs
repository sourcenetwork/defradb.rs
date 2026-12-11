use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{generate_cid_from_bytes, Block, DAGLink};
use defra_core::block_delta::{
    ChunkOfDelta, CollectionDefinitionDeltaPayload, FieldDefinitionDeltaPayload, LwwDeltaPayload,
};
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_core::{CrdtDelta, Encryption};
use schema::{
    CType, ScalarKind, CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_FIELD,
    CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD,
};
use storage::RegolithStore;

const SIBLING: &str = "sibling";

pub(super) async fn install(
    database: &db::DB<RegolithStore>,
    blocks: &DefraBlockstore<RegolithStore>,
    handler: &DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>,
    custom_field: &str,
) -> db::Collection {
    let parent = database.get_collection("Article").unwrap().unwrap();
    let mut names = vec![
        CHUNK_SOURCE_ID_FIELD,
        CHUNK_TEXT_FIELD,
        CHUNK_HASH_FIELD,
        CHUNK_SOURCE_CID_FIELD,
        SIBLING,
    ];
    if !names.contains(&custom_field) {
        names.push(custom_field);
    }
    let mut links = Vec::new();
    for name in names {
        let mut field = FieldDefinitionDeltaPayload::new(1)
            .with_name(name)
            .with_scalar_kind(ScalarKind::NillableString as u8);
        if name == custom_field {
            field = field
                .with_crdt(CType::CUSTOM_CODE)
                .with_custom_crdt("probe");
        }
        let (cid, _) = put(
            blocks,
            Block::new(CrdtDelta::FieldDefinition(field), vec![], vec![]),
        )
        .await;
        links.push(DAGLink::new(name, cid));
    }
    let source = FieldDefinitionDeltaPayload::new(1)
        .with_name(CHUNK_SOURCE_FIELD)
        .with_collection_id(parent.collection_id());
    let (source, _) = put(
        blocks,
        Block::new(CrdtDelta::FieldDefinition(source), vec![], vec![]),
    )
    .await;
    links.push(DAGLink::new(CHUNK_SOURCE_FIELD, source));
    let mut payload = CollectionDefinitionDeltaPayload::new(1).with_name(super::CHUNKS);
    payload.chunk_of = Some(Box::new(ChunkOfDelta {
        collection: "Article".into(),
        field: "body".into(),
    }));
    let (cid, bytes) = put(
        blocks,
        Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![],
            links,
        ),
    )
    .await;
    let outcome = handler
        .handle_block(&cid, &bytes, BlockMetadata::schema_sync())
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
    let local = database.get_collection(super::CHUNKS).unwrap().unwrap();
    assert_ne!(local.version_id(), cid.to_string());
    let collection = database
        .get_collection_by_version_id_full(&cid.to_string())
        .await
        .unwrap()
        .unwrap();
    assert!(collection.schema().chunk_of.is_some());
    assert_eq!(
        collection
            .schema()
            .field_by_name(custom_field)
            .unwrap()
            .crdt_type,
        CType::Custom(schema::CrdtName::new("probe").unwrap())
    );
    collection
}

pub(super) async fn encrypted_sibling(
    blocks: &DefraBlockstore<RegolithStore>,
    collection: &db::Collection,
    encryption: &Encryption,
    encryption_cid: Cid,
) -> DAGLink {
    let plain = crdt::FieldCrdt::encode(
        &crdt::field::LwwField,
        &document::NormalValue::String("encrypted sibling".into()),
    )
    .unwrap();
    let (data, _) =
        crypto::encryption::aes::encrypt_aes(&plain, &encryption.key, &[], true).unwrap();
    let mut block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: SIBLING.into(),
            collection_version_id: collection.version_id().into(),
            priority: 2,
            data,
        }),
        vec![],
        vec![],
    );
    block.encryption = Some(encryption_cid);
    let (cid, _) = put(blocks, block).await;
    DAGLink::new(SIBLING, cid)
}

async fn put(blocks: &DefraBlockstore<RegolithStore>, block: Block) -> (Cid, Vec<u8>) {
    let bytes = block.to_dag_cbor().unwrap();
    let cid = generate_cid_from_bytes(&bytes).unwrap();
    blocks.put(&cid, &bytes).await.unwrap();
    (cid, bytes)
}
