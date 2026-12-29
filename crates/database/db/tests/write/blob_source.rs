//! A write can name a `Blob` value that a document its writer may read holds.

use std::sync::Arc;

use acp::DocumentACP;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::{BlobValue, RequestContext};
use document::{BlobClaim, DocID, Document, NormalValue};
use identity::Did;
use query::access_hooks::{ReadRequest, ReadValidator};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::CollectionVersion;
use serde_json::Value;
use storage::RegolithStore;

use crate::blob_pieces_read::{bytes, LARGE, SDL};

const PRIVATE_SDL: &str = r#"type Recording @policy(id: "recordings", resource: "recordings") { title: String audio: Blob }"#;

fn alice() -> Did {
    Did::new("did:key:z6MknSLrJoTcukLrE435hVNQT4JUhbvWLX4kUzqkEStBU8Vi").unwrap()
}

fn bob() -> Did {
    Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap()
}

struct Node {
    db: Arc<DB>,
    acp: Arc<dyn DocumentACP>,
}

impl Node {
    async fn new(sdl: &str) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        )));
        db.set_document_acp(acp.clone());
        Self { db, acp }
    }

    fn runner(&self) -> QueryRunner {
        QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(self.db.clone()),
            DbCollectionProvider::new_arc(self.db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(self.db.clone())))
        .with_acp(self.acp.clone())
    }

    /// Creates a document whose audio is `audio`, written as GraphQL input.
    async fn add(
        &self,
        runner: QueryRunner,
        audio: &str,
        caller: Option<Did>,
    ) -> Result<DocID, String> {
        let mut request = QueryRequest::new(format!(
            r#"mutation {{ add_Recording(input: {{title: "talk", audio: {audio}}}) {{ _docID }} }}"#
        ));
        request.identity = caller;
        let response = runner.execute(request).await;
        if let Some(error) = response.errors.first() {
            return Err(error.message.clone());
        }
        let data: Value = response.data.unwrap();
        let id = data["add_Recording"][0]["_docID"].as_str().unwrap();
        Ok(id.parse().unwrap())
    }

    async fn stored_audio(&self, doc_id: &DocID) -> BlobValue {
        let doc = AutoCommitMutator::new(self.db.clone())
            .get_for_update("Recording", doc_id)
            .await
            .unwrap()
            .expect("the document is stored");
        match doc.get("audio") {
            Some(NormalValue::Blob(blob)) => blob.clone(),
            other => panic!("audio is not a blob: {other:?}"),
        }
    }

    /// A write that took its value from `source` when it still could, stored now.
    async fn store_claim(&self, source: &DocID, caller: Did) -> Result<(), String> {
        let value = self.stored_audio(source).await;
        let collection = self.db.get_collection("Recording").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("title", NormalValue::String("copy".into()))
            .unwrap();
        doc.record_claim(BlobClaim {
            field: "audio".into(),
            value: value.id(),
            doc_id: source.to_string(),
            root: value.pieces_root().unwrap(),
            held: None,
        });
        let context = RequestContext::ambient()
            .with_identity(Some(caller.to_string()))
            .with_creator(Some(caller.to_string()));
        AutoCommitMutator::new(self.db.clone())
            .create_as(&context, "Recording", doc)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

fn inline(value: &[u8]) -> String {
    format!(r#""{}""#, STANDARD.encode(value))
}

fn named(value: &[u8]) -> String {
    let id = BlobValue::inline(value.to_vec()).id();
    format!(r#"{{hash: "{}", size: {}}}"#, id.to_cid(), id.size())
}

fn refusal(value: &[u8]) -> String {
    let id = BlobValue::inline(value.to_vec()).id();
    format!("value not held by this writer. Hash: {}", id.to_cid())
}

/// An app that hides every document.
struct HidesAll;

#[async_trait]
impl ReadValidator for HidesAll {
    fn governs(&self, _: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, _: &ReadRequest<'_>) -> query::Result<bool> {
        Ok(false)
    }
}

#[test]
fn a_write_names_a_value_another_document_holds() {
    workers::block_on(async {
        let node = Node::new(SDL).await;
        let audio = bytes(LARGE);
        let source = node
            .add(node.runner(), &inline(&audio), None)
            .await
            .unwrap();

        let copy = node.add(node.runner(), &named(&audio), None).await;

        // The same content gives the same ID, so this one says it exists.
        assert_eq!(
            copy.unwrap_err(),
            format!("a document with the given ID already exists. DocID: {source}")
        );
        let request = QueryRequest::new(format!(
            r#"mutation {{ add_Recording(input: {{title: "copy", audio: {}}}) {{ _docID }} }}"#,
            named(&audio)
        ));
        let response = node.runner().execute(request).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let data = response.data.unwrap();
        let copy: DocID = data["add_Recording"][0]["_docID"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let root = node.stored_audio(&copy).await.pieces_root().unwrap();
        assert_eq!(
            Some(root),
            node.stored_audio(&source).await.pieces_root(),
            "the pieces are shared"
        );
        let txn = node.db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let owned = db::docid::map::owns_pieces(&systemstore, &root, &copy.to_string())
            .await
            .unwrap();
        drop(systemstore);
        txn.discard().unwrap();
        assert!(owned, "the copy has the pieces as its own");
    })
    .unwrap();
}

#[test]
fn a_document_the_reader_is_not_shown_gives_no_value() {
    workers::block_on(async {
        let node = Node::new(SDL).await;
        let audio = bytes(LARGE);
        node.add(node.runner(), &inline(&audio), None)
            .await
            .unwrap();
        let hidden = node.runner().with_read_validator(Arc::new(HidesAll));
        let refused = node.add(hidden, &named(&audio), None).await;
        assert_eq!(refused.unwrap_err(), refusal(&audio));
    })
    .unwrap();
}

#[test]
fn a_document_purged_before_the_commit_gives_no_value() {
    workers::block_on(async {
        let node = Node::new(SDL).await;
        let audio = bytes(LARGE);
        let source = node
            .add(node.runner(), &inline(&audio), None)
            .await
            .unwrap();
        node.store_claim(&source, alice()).await.unwrap();

        let value = node.stored_audio(&source).await;
        let claim = BlobClaim {
            field: "audio".into(),
            value: value.id(),
            doc_id: source.to_string(),
            root: value.pieces_root().unwrap(),
            held: None,
        };
        node.db
            .purge_by_doc_ids_as(
                &RequestContext::ambient(),
                "Recording",
                std::slice::from_ref(&source),
            )
            .await
            .unwrap();
        let collection = node.db.get_collection("Recording").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("title", NormalValue::String("late".into()))
            .unwrap();
        doc.record_claim(claim);
        let refused = AutoCommitMutator::new(node.db.clone())
            .create("Recording", doc)
            .await
            .map(|_| ());
        assert_eq!(refused.unwrap_err().to_string(), refusal(&audio));
    })
    .unwrap();
}

#[test]
fn a_reader_revoked_before_the_commit_gets_no_value() {
    workers::block_on(async {
        let node = Node::new(PRIVATE_SDL).await;
        let audio = bytes(LARGE);
        let source = node
            .add(node.runner(), &inline(&audio), Some(alice()))
            .await
            .unwrap();
        node.store_claim(&source, alice()).await.unwrap();
        let refused = node.store_claim(&source, bob()).await;
        assert_eq!(refused.unwrap_err(), refusal(&audio));
    })
    .unwrap();
}
