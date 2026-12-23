//! Sync queries: registering them, and the prolly tree each keeps of the live
//! documents that match it (`proofs/tla/QueryTreeMaintenance.tla`).
#[path = "../common/mod.rs"]
mod common;

mod register;
mod removal;
mod tree;
mod tree_merge;

use std::num::NonZeroU32;
use std::sync::Arc;

use bytes::Bytes;
use cid::Cid;
use db::sync_query::{SyncQuery, SyncQueryStatus};
use db::{AutoCommitMutator, DB};
use document::{DocID, Document};
use prolly::{Hash, Tree};
use query::mutator::DocMutator;
use schema::CollectionVersion;
use serde_json::Value;
use storage::stores::prolly_nodes::ProllyNodes;
use storage::RegolithStore;

const USERS: &str = "Users";
const USERS_SDL: &str = "type Users { name: String age: Int }";

/// One node with the `Users` collection.
#[derive(Clone)]
struct Node {
    store: Arc<RegolithStore>,
    db: Arc<DB>,
}

/// A committed write: the document and the composite block it made.
struct Written {
    doc_id: DocID,
    cid: Cid,
    block: Bytes,
}

impl Node {
    async fn open() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let node = Self {
            db: Arc::new(DB::from_arc(Arc::clone(&store)).unwrap()),
            store,
        };
        node.db
            .add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        node
    }

    /// A node reopened on `store`, as after a restart.
    async fn reopen(store: Arc<RegolithStore>) -> Self {
        let db = Arc::new(DB::open_from_arc(Arc::clone(&store)).await.unwrap());
        Self { store, db }
    }

    /// A fresh node whose lens store passes documents through unchanged.
    async fn open_with_lens() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut raw = DB::from_arc(Arc::clone(&store)).unwrap();
        raw.set_lens_store(Arc::new(lens::MemoryTransformStore::new()));
        let db = Arc::new(raw);
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        Self { store, db }
    }

    /// A node on `store` whose database is already open.
    fn attach(store: Arc<RegolithStore>, db: DB) -> Self {
        Self {
            store,
            db: Arc::new(db),
        }
    }

    fn version(&self) -> CollectionVersion {
        self.db.require_collection(USERS).unwrap().schema().clone()
    }

    fn mutator(&self) -> AutoCommitMutator {
        AutoCommitMutator::new(Arc::clone(&self.db))
    }

    async fn create(&self, name: &str, age: i64) -> Written {
        let doc = Document::from_json_str(
            &format!(r#"{{"name": "{name}", "age": {age}}}"#),
            self.version(),
        )
        .unwrap();
        let created = self.mutator().create(USERS, doc).await.unwrap();
        Written {
            doc_id: created.doc_id,
            cid: created.commit_cid.unwrap(),
            block: created.commit_block.unwrap(),
        }
    }

    async fn update(&self, doc_id: &DocID, field: &str, value: document::NormalValue) -> Written {
        let mutator = self.mutator();
        let mut doc = mutator
            .get_for_update(USERS, doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set(field, value).unwrap();
        let updated = mutator
            .update(
                USERS,
                doc,
                rapidhash::RapidHashSet::from_iter([field.to_string()]),
            )
            .await
            .unwrap();
        Written {
            doc_id: doc_id.clone(),
            cid: updated.commit_cid.unwrap(),
            block: updated.commit_block.unwrap(),
        }
    }

    async fn delete(&self, doc_id: &DocID) {
        assert!(self.mutator().delete(USERS, doc_id).await.unwrap().existed);
    }

    async fn add(&self, filter: &str) -> SyncQuery {
        self.db
            .add_sync_query(USERS, serde_json::from_str(filter).unwrap())
            .await
            .unwrap()
    }

    async fn drain(&self) {
        self.db.drain_sync_queries().await.unwrap();
    }

    async fn drain_pages(&self, pages: usize) {
        self.db.drain_sync_queries_pages(pages).await.unwrap();
    }

    async fn status(&self, id: &str) -> SyncQueryStatus {
        self.db.sync_query_status(id).await.unwrap()
    }

    /// The tree's entries, as its root names them, in key order.
    async fn entries(&self, id: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        let Some(root) = self.status(id).await.root else {
            return Vec::new();
        };
        let mut hash = [0; 32];
        hex::decode_to_slice(root, &mut hash).unwrap();
        let nodes = ProllyNodes::new(Arc::clone(&self.store), self.db.options().retry_options());
        let tree = Tree::from_root(Some(Hash(hash)), NonZeroU32::new(32).unwrap());
        let mut cursor = tree.iter(&nodes);
        let mut entries = Vec::new();
        while let Some(item) = cursor.next().await {
            let item = item.unwrap();
            entries.push((item.key, item.value));
        }
        entries
    }

    /// The IDs of the documents the tree holds, in key order.
    async fn members(&self, id: &str) -> Vec<DocID> {
        self.entries(id)
            .await
            .into_iter()
            .map(|(key, _)| DocID::from_bytes(&key).unwrap())
            .collect()
    }
}

/// The document IDs `written` names, in the tree's key order.
fn sorted(written: &[&Written]) -> Vec<DocID> {
    let mut ids: Vec<DocID> = written
        .iter()
        .map(|written| written.doc_id.clone())
        .collect();
    ids.sort_by_key(DocID::to_bytes);
    ids
}

/// The leaf a document with composite heads `heads` has: the version byte,
/// the count, then each CID framed by its length, sorted by its bytes.
fn leaf(heads: &[Cid]) -> Vec<u8> {
    let mut cids: Vec<Vec<u8>> = heads.iter().map(Cid::to_bytes).collect();
    cids.sort();
    let mut value = vec![1, cids.len() as u8];
    for cid in cids {
        value.push(cid.len() as u8);
        value.extend(cid);
    }
    value
}

fn filter(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}
