//! What one page of owed chunks does when something goes wrong for some of
//! them only (`defra.chunk.embed.deferred.key_failure`,
//! `defra.chunk.embed.deferred.busy_page`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use db::database::{DbOptions, DB};
use db::{AutoCommitMutator, DbBlockDocIDResolver, DbDocCollectionLookup};
use defra_core::encryption::{set_encryption_config, EncryptionConfig};
use document::{DocID, Document, NormalValue};
use kms::{
    DefraKms, EncryptionCid, FetchEncryptionKeyReply, FetchEncryptionKeyRequest, KeyResults,
    KeyScope, KmsService, MemoryKeyStore, NacDacPolicy, PeerIdentity,
};
use query::mutator::DocMutator;
use regolith::sync::{Atom, OnceCell};

use super::embedding::Provider;
use crate::common::failing_write_store::FailingWriteStore;

const CHUNKS: &str = "Article__body_chunk";

/// A KMS that makes no key for the first chunk it is asked one for, once armed.
struct OneRefused {
    inner: DefraKms,
    armed: AtomicUsize,
    refused: Atom<Option<String>>,
}

#[async_trait::async_trait]
impl KmsService for OneRefused {
    async fn get_keys(
        &self,
        ctx: &kms::RequestContext,
        cids: &[EncryptionCid],
    ) -> kms::Result<KeyResults> {
        self.inner.get_keys(ctx, cids).await
    }

    async fn generate_key(
        &self,
        ctx: &kms::RequestContext,
        scope: KeyScope,
    ) -> kms::Result<(EncryptionCid, [u8; 32])> {
        if self.armed.load(Ordering::SeqCst) > 0 {
            if let KeyScope::Document { doc_id, .. } = &scope {
                if self.refused.load_clone().is_none() {
                    self.refused.store(Some(doc_id.clone()));
                }
                if self.refused.load_clone().as_ref() == Some(doc_id) {
                    return Err(kms::Error::KeyUnavailable);
                }
            }
        }
        self.inner.generate_key(ctx, scope).await
    }

    async fn serve_request(
        &self,
        from: PeerIdentity,
        req: FetchEncryptionKeyRequest,
    ) -> kms::Result<FetchEncryptionKeyReply> {
        self.inner.serve_request(from, req).await
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.key_failure")]
fn a_chunk_whose_key_fails_holds_up_no_other() {
    workers::block_on(async {
        let provider = Provider::start();
        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &provider.sdl(""),
        )
        .await
        .unwrap();
        let acp = Arc::new(acp::LocalDocumentACP::new(Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let policy = Arc::new(NacDacPolicy::new(
            acp,
            Arc::new(DbDocCollectionLookup::new(Arc::clone(&db))),
        ));
        let service = Arc::new(OneRefused {
            inner: DefraKms::new(
                Arc::new(MemoryKeyStore::new()),
                Vec::new(),
                policy,
                Arc::new(DbBlockDocIDResolver::new(Arc::clone(&db))),
                identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                    .unwrap(),
            ),
            armed: AtomicUsize::new(0),
            refused: Atom::new(None),
        });
        db.set_kms(service.clone());
        let mut doc = Document::new(db.require_collection("Article").unwrap().schema_arc());
        doc.set(
            "body",
            NormalValue::String(
                "One paragraph, which is long enough to be alone.\n\nAnother paragraph, with more words than the first.\n\nA third paragraph, which says nothing new at all."
                    .into(),
            ),
        )
        .unwrap();
        set_encryption_config(Some(EncryptionConfig {
            encrypt_doc: false,
            encrypt_fields: vec!["body".to_string()],
        }));
        AutoCommitMutator::new(Arc::clone(&db))
            .create("Article", doc)
            .await
            .unwrap();
        set_encryption_config(None);
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 3);

        service.armed.store(1, Ordering::SeqCst);
        let failed = db.drain_chunk_embeddings().await;
        assert!(service.refused.load_clone().is_some(), "a key was asked for");
        assert!(failed.is_err());
        assert_eq!(
            db.embedding_status(CHUNKS).await.unwrap().pending,
            1,
            "{failed:?}"
        );

        service.armed.store(0, Ordering::SeqCst);
        db.drain_chunk_embeddings().await.unwrap();
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 0);
    })
    .unwrap()
}

const PARAGRAPHS: usize = 64;

fn paragraphs(edited: usize) -> String {
    (0..PARAGRAPHS)
        .map(|i| match i + edited >= PARAGRAPHS {
            true => format!("Paragraph {i} was edited, so it says something more."),
            false => format!("Paragraph {i} tells a story of its own, and then ends."),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn set_body(db: &Arc<DB<FailingWriteStore>>, id: &DocID, body: String) {
    let mut doc = Document::new(db.require_collection("Article").unwrap().schema_arc());
    doc.set_id(id.clone());
    doc.set("body", NormalValue::String(body)).unwrap();
    let changed = ["body".to_string()].into_iter().collect();
    AutoCommitMutator::new(Arc::clone(db))
        .update("Article", doc, changed)
        .await
        .unwrap();
}

/// Before each commit of the page an edit of the article deletes one of the
/// page's chunks, the last one left. The page still lands.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.busy_page")]
fn a_page_lands_under_a_steady_stream_of_edits() {
    workers::block_on(async {
        let provider = Provider::start();
        let node: Arc<OnceCell<(Arc<DB<FailingWriteStore>>, DocID)>> = Arc::new(OnceCell::new());
        let (runs, armed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let store = FailingWriteStore::in_memory(Arc::new({
            let (node, runs, armed) = (Arc::clone(&node), Arc::clone(&runs), Arc::clone(&armed));
            move |key: &[u8], value: Option<&[u8]>| {
                // The page truncates its log last, once per run.
                let truncates = value.is_none() && key.windows(7).any(|part| part == b"/celog/");
                if !truncates || armed.load(Ordering::SeqCst) == 0 {
                    return Ok(());
                }
                let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
                if run < PARAGRAPHS {
                    let node = Arc::clone(&node);
                    std::thread::spawn(move || {
                        workers::block_on(async {
                            let (db, id) = node.get().unwrap();
                            set_body(db, id, paragraphs(run)).await;
                        })
                        .unwrap()
                    })
                    .join()
                    .unwrap();
                }
                Ok(())
            }
        }));
        let db = Arc::new(DB::with_options(store, DbOptions::default()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), &provider.sdl(""))
            .await
            .unwrap();
        let mut doc = Document::new(db.require_collection("Article").unwrap().schema_arc());
        doc.set("body", NormalValue::String(paragraphs(0))).unwrap();
        let id = AutoCommitMutator::new(Arc::clone(&db))
            .create("Article", doc)
            .await
            .unwrap()
            .doc_id;
        let _ = node.set((Arc::clone(&db), id));
        armed.store(1, Ordering::SeqCst);

        let drained = db.drain_chunk_embeddings().await;

        assert!(drained.is_ok(), "{drained:?}");
        assert_eq!(db.embedding_status(CHUNKS).await.unwrap().pending, 0);
    })
    .unwrap()
}
