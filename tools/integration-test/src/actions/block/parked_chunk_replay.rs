use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, DAGLink};
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_core::{
    CompositeDeltaPayload, CrdtDelta, CustomDeltaPayload, Encryption, RequestContext,
};
use serde::{Deserialize, Serialize};
use storage::corekv::IterOptions;
use storage::keys::ParkedCrdtBlockKey;
use storage::{RegolithStore, RegolithStoreOptions};
use testo::prelude::*;

use crate::test_case::State;

mod existing;
mod peer;
mod under_heads;
mod vector;

const SDL: &str = r#"type Article {
    body: String @chunk
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m")
}"#;
const CHUNKS: &str = "Article__body_chunk";
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ParkedChunkReplay {
    #[default]
    Vector,
    NoVector,
    /// [`NoVector`](Self::NoVector) of a type that replicates operations, whose
    /// merge never reaches the state merge's own vector check.
    OpsNoVector,
    PeerChanged,
    PeerComposite,
    PeerLinked,
    VectorOnExisting,
    /// A later composite links the same parked vector block again.
    VectorRelinked,
}

impl ParkedChunkReplay {
    fn field(self) -> &'static str {
        match self {
            Self::Vector
            | Self::NoVector
            | Self::OpsNoVector
            | Self::VectorOnExisting
            | Self::VectorRelinked => "body_v",
            Self::PeerChanged => schema::CHUNK_SOURCE_CID_FIELD,
            Self::PeerComposite | Self::PeerLinked => "probeValue",
        }
    }

    fn rejects(self) -> bool {
        matches!(self, Self::NoVector | Self::OpsNoVector | Self::PeerChanged)
    }

    fn reason(self) -> String {
        match self {
            Self::NoVector | Self::OpsNoVector => {
                "a chunk's vector must be a list of numbers. Field: body_v".into()
            }
            _ => format!(
                "a chunk cannot change after it is created. Field: {}",
                self.field()
            ),
        }
    }

    fn vector(self) -> bool {
        matches!(self, Self::Vector | Self::NoVector | Self::OpsNoVector)
    }

    /// Whether the fixture's vector type replicates operations.
    fn ops(self) -> bool {
        matches!(self, Self::OpsNoVector)
    }
}

impl Action for ParkedChunkReplay {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::VectorOnExisting => state.block_on(existing::replay()),
            Self::VectorRelinked => state.block_on(under_heads::relinked()),
            fixture => state.block_on(replay(*fixture)),
        }
    }
}

async fn replay(fixture: ParkedChunkReplay) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        RegolithStore::open_with_options(dir.path(), RegolithStoreOptions::default()).unwrap(),
    );
    let database = Arc::new(db::DB::from_arc(store.clone()).unwrap());
    database
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let blocks = Arc::new(DefraBlockstore::new(store.clone(), false));
    let handler = DbMergeHandler::new(database.clone(), blocks.clone());
    let collection = if fixture.vector() {
        install_custom_vector_fixture(&database).await
    } else {
        peer::install(&database, &blocks, &handler, fixture.field()).await
    };
    let incoming = if matches!(
        fixture,
        ParkedChunkReplay::NoVector | ParkedChunkReplay::OpsNoVector
    ) {
        document::NormalValue::Float64Array(Vec::new())
    } else if fixture.vector() {
        vector::value(2.0)
    } else {
        document::NormalValue::String("candidate".into())
    };
    let field = Block::new(
        CrdtDelta::Custom(CustomDeltaPayload {
            crdt: "probe".into(),
            field_name: fixture.field().into(),
            priority: 2,
            nonce: None,
            collection_version_id: collection.version_id().into(),
            data: vector::encode(fixture.ops(), &incoming).unwrap(),
        }),
        vec![],
        vec![],
    );
    let bytes = field.to_dag_cbor().unwrap();
    let cid = defra_core::block::generate_cid_from_bytes(&bytes).unwrap();
    blocks.put(&cid, &bytes).await.unwrap();
    let encryption = Encryption::new(vec![7; 32]);
    let encryption_cid = encryption.generate_cid().unwrap();
    blocks
        .put(&encryption_cid, &encryption.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let mut links = vec![DAGLink::new(fixture.field(), cid)];
    if matches!(fixture, ParkedChunkReplay::PeerLinked) {
        links
            .push(peer::encrypted_sibling(&blocks, &collection, &encryption, encryption_cid).await);
    }
    let mut composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: collection.version_id().into(),
            priority: 2,
            status: 1,
        }),
        vec![],
        links,
    );
    if !matches!(fixture, ParkedChunkReplay::PeerLinked) {
        composite.encryption = Some(encryption_cid);
    }
    let bytes = composite.to_dag_cbor().unwrap();
    let composite_cid = defra_core::block::generate_cid_from_bytes(&bytes).unwrap();
    let doc_id = db::block::builder::derive_doc_id(&composite_cid);
    blocks.put(&composite_cid, &bytes).await.unwrap();
    let outcome = handler
        .handle_block(
            &composite_cid,
            &bytes,
            BlockMetadata::normal(
                &doc_id,
                collection.collection_id(),
                "did:key:parked-chunk",
                Some("peer"),
                false,
            ),
        )
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
    let parked = records(&database, ParkedCrdtBlockKey::PREFIX.as_bytes()).await;
    assert_eq!(parked.len(), 1);
    assert!(
        records(&database, ParkedCrdtBlockKey::FAILED_PREFIX.as_bytes())
            .await
            .is_empty()
    );
    assert_eq!(handler.replay_parked().await.unwrap(), 0);
    assert_eq!(
        records(&database, ParkedCrdtBlockKey::PREFIX.as_bytes()).await,
        parked
    );
    drop((handler, blocks, collection));
    database.close().await.unwrap();
    drop((database, store));

    let store = Arc::new(
        RegolithStore::open_with_options(
            dir.path(),
            RegolithStoreOptions::default()
                .with_crdts(crdt::Crdts::new([vector::registration(fixture.ops())]).unwrap()),
        )
        .unwrap(),
    );
    let database = Arc::new(db::DB::open_from_arc(store.clone()).await.unwrap());
    if fixture.vector() {
        install_custom_vector_fixture(&database).await;
    }
    let blocks = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(database.clone(), blocks);
    let before = snapshot(&database).await;
    let merged = handler.replay_parked().await.unwrap();
    assert!(records(&database, ParkedCrdtBlockKey::PREFIX.as_bytes())
        .await
        .is_empty());
    let failed = records(&database, ParkedCrdtBlockKey::FAILED_PREFIX.as_bytes()).await;
    assert_eq!(
        merged,
        usize::from(!fixture.rejects()),
        "{fixture:?}: {:?}",
        failed
            .iter()
            .map(|(_, record)| String::from_utf8_lossy(record))
            .collect::<Vec<_>>()
    );
    let after = snapshot(&database).await;
    if fixture.rejects() {
        assert_eq!(failed.len(), 1);
        assert_eq!(
            failed[0].0,
            ParkedCrdtBlockKey::failed(&parked[0].0).unwrap()
        );
        let record: serde_json::Value = serde_json::from_slice(&failed[0].1).unwrap();
        assert_eq!(record["cid"], cid.to_string());
        let reason = fixture.reason();
        assert!(
            record["error"].as_str().unwrap().contains(&reason),
            "{record}"
        );
        assert_eq!(after, before);
    } else {
        assert!(failed.is_empty());
        assert_ne!(after[1], before[1]);
    }
    assert_eq!(handler.replay_parked().await.unwrap(), 0);
    assert_eq!(
        records(&database, ParkedCrdtBlockKey::FAILED_PREFIX.as_bytes()).await,
        failed
    );
    database.close().await.unwrap();
}

async fn install_custom_vector_fixture(database: &db::DB<RegolithStore>) -> db::Collection {
    let collection = database.get_collection(CHUNKS).unwrap().unwrap();
    let mut definition = collection.schema().clone();
    let field = definition
        .fields
        .iter_mut()
        .find(|field| field.name == "body_v")
        .unwrap();
    field.crdt_type = schema::CType::Custom(schema::CrdtName::new("probe").unwrap());
    assert_eq!(
        database.add_collection_to_cache(definition).await.unwrap(),
        db::Cached::Taken
    );
    database.get_collection(CHUNKS).unwrap().unwrap()
}

async fn records(database: &db::DB<RegolithStore>, prefix: &[u8]) -> Entries {
    let txn = database.new_txn(true).await.unwrap();
    let mut iter = txn
        .systemstore()
        .unwrap()
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut records = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        records.push((pair.key.to_vec(), pair.value.to_vec()));
    }
    iter.close().await.unwrap();
    records
}

async fn snapshot(database: &db::DB<RegolithStore>) -> Vec<Entries> {
    let txn = database.new_txn(true).await.unwrap();
    let mut snapshots = Vec::new();
    for namespace in [txn.datastore().unwrap(), txn.headstore().unwrap()] {
        let mut iter = namespace.iterator(IterOptions::new()).await.unwrap();
        let mut entries = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            entries.push((pair.key.to_vec(), pair.value.to_vec()));
        }
        iter.close().await.unwrap();
        snapshots.push(entries);
    }
    snapshots
}
