//! [`ScopedFetcher`](super::ScopedFetcher) on its own: a read of a collection
//! the walk did not decide is refused before it reaches the fetcher it wraps,
//! a read it did decide is forwarded, and the reads the module documents as
//! exempt pass through.

use std::sync::Arc;

use document::{CommitRow, Document, NormalValue};
use identity::Did;
use rapidhash::RapidHashSet;
use regolith::sync::Atom;
use schema::{CollectionVersion, FieldDescription, FieldKind};

use super::{DecidedCollections, ScopedFetcher};
use crate::doc_stream::DocStream;
use crate::error::{QueryError, Result};
use crate::fetcher::{
    AnchoredDocument, CommitsQueryOptions, DocFetcher, DocumentArrivalOptions, DocumentArrivalPage,
    DocumentReader, DocumentUpdateOptions, DocumentUpdatePage, FetchByIdsResult, HistoricalAnchor,
    IndexEntryValues, IndexScanResult, JsonConflict, JsonConflictOptions, RawDocStream,
    VectorCandidates,
};
use crate::planner::index_selection::{IndexScanParams, IndexScanType};

/// A fetcher that records every read it receives. Nothing is refused here: a
/// call that reaches it is a call the backstop let through.
#[derive(Clone)]
struct Recording {
    methods: Arc<Atom<Vec<&'static str>>>,
}

impl Recording {
    fn new() -> Self {
        Self {
            methods: Arc::new(Atom::new(Vec::new())),
        }
    }

    fn note(&self, method: &'static str) {
        self.methods.rcu(|methods| {
            let mut methods = methods.clone();
            methods.push(method);
            methods
        });
    }

    fn methods(&self) -> Vec<&'static str> {
        self.methods.load_clone()
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl DocFetcher for Recording {
    fn computing<'a>(
        &'a self,
        _fields: &crate::function_fields::FunctionFields,
    ) -> Option<Box<dyn DocFetcher + 'a>> {
        self.note("computing");
        Some(Box::new(self.clone()))
    }

    async fn compute_function_fields(&self, _collection: &str, _doc: Document) -> Result<Document> {
        self.note("compute_function_fields");
        Err(QueryError::execution("guest failed"))
    }

    async fn get_all(&self, _collection_name: &str) -> Result<Vec<Document>> {
        self.note("get_all");
        Ok(Vec::new())
    }

    async fn stream_all_with_deleted(
        &self,
        _collection_name: &str,
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.note("stream_all_with_deleted");
        Ok(Box::new(crate::doc_stream::VecStream::new(Vec::new())))
    }

    async fn stream_index_scan(
        &self,
        _collection_name: &str,
        _params: &IndexScanParams,
        _show_deleted: bool,
    ) -> Result<Option<Box<dyn DocStream>>> {
        self.note("stream_index_scan");
        Ok(None)
    }

    async fn stream_by_doc_short_ids(
        &self,
        _collection_name: &str,
        _doc_short_ids: &[u64],
        _show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.note("stream_by_doc_short_ids");
        Ok(Box::new(crate::doc_stream::VecStream::new(Vec::new())))
    }

    async fn get_by_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        self.note("get_by_ids");
        Ok(FetchByIdsResult::all_found(Vec::new()))
    }

    async fn get_by_field_value(
        &self,
        _collection_name: &str,
        _field_name: &str,
        _value: &str,
    ) -> Result<Vec<Document>> {
        self.note("get_by_field_value");
        Ok(Vec::new())
    }

    async fn get_by_index_scan(
        &self,
        _collection_name: &str,
        _params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        self.note("get_by_index_scan");
        Ok(IndexScanResult::new(Vec::new()))
    }

    async fn index_prefix_entries(
        &self,
        _collection_name: &str,
        _index_name: &str,
        _prefixes: &[Vec<NormalValue>],
    ) -> Result<Option<Vec<Vec<IndexEntryValues>>>> {
        self.note("index_prefix_entries");
        Ok(Some(Vec::new()))
    }

    async fn index_entries_outside(
        &self,
        _collection_name: &str,
        _index_name: &str,
        _known: &RapidHashSet<u64>,
        _limit: usize,
    ) -> Result<Option<Vec<IndexEntryValues>>> {
        self.note("index_entries_outside");
        Ok(Some(Vec::new()))
    }

    async fn get_by_index_prefix_with_values(
        &self,
        _collection_name: &str,
        _index_name: &str,
        _prefix_values: &[NormalValue],
    ) -> Result<Option<Vec<crate::fetcher::IndexScanEntry>>> {
        self.note("get_by_index_prefix_with_values");
        Ok(Some(Vec::new()))
    }

    async fn estimate_index_scan(
        &self,
        _collection_name: &str,
        _params: &IndexScanParams,
        _cap: u64,
    ) -> Result<Option<u64>> {
        self.note("estimate_index_scan");
        Ok(Some(1))
    }

    async fn estimate_document_scan(
        &self,
        _collection_name: &str,
        _show_deleted: bool,
        _cap: u64,
    ) -> Result<Option<u64>> {
        self.note("estimate_document_scan");
        Ok(Some(1))
    }

    async fn search_fulltext_scored_within(
        &self,
        _collection_name: &str,
        _field_name: &str,
        _query: &str,
        _candidates: Option<&[u64]>,
    ) -> Result<rapidhash::RapidHashMap<String, f64>> {
        self.note("search_fulltext_scored");
        Ok(Default::default())
    }

    async fn vector_search(
        &self,
        _collection_name: &str,
        _index_id: u32,
        _query_vector: &[f64],
        _k: usize,
        _effort: Option<usize>,
    ) -> Result<VectorCandidates> {
        self.note("vector_search");
        Ok(VectorCandidates::default())
    }

    async fn open_raw_collection_stream(
        &self,
        _collection_name: &str,
        _expected_version_id: &str,
        _show_deleted: bool,
        _need_doc_id: bool,
        _limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        self.note("open_raw_collection_stream");
        Ok(None)
    }

    async fn open_raw_index_stream(
        &self,
        _collection_name: &str,
        _expected_version_id: &str,
        _params: &IndexScanParams,
        _show_deleted: bool,
        _need_doc_id: bool,
        _limit_hint: Option<usize>,
    ) -> Result<Option<Box<dyn RawDocStream>>> {
        self.note("open_raw_index_stream");
        Ok(None)
    }

    async fn get_commits(&self, _options: &CommitsQueryOptions) -> Result<Vec<CommitRow>> {
        self.note("get_commits");
        Ok(Vec::new())
    }

    async fn get_document_arrivals(
        &self,
        _options: &DocumentArrivalOptions,
        _reader: &DocumentReader<'_>,
    ) -> Result<DocumentArrivalPage> {
        self.note("get_document_arrivals");
        Ok(DocumentArrivalPage::default())
    }

    async fn get_document_updates(
        &self,
        _options: &DocumentUpdateOptions,
        _reader: &DocumentReader<'_>,
    ) -> Result<DocumentUpdatePage> {
        self.note("get_document_updates");
        Ok(DocumentUpdatePage::default())
    }

    async fn get_json_conflicts(
        &self,
        _options: &JsonConflictOptions,
    ) -> Result<Vec<JsonConflict>> {
        self.note("get_json_conflicts");
        Ok(Vec::new())
    }

    async fn get_document_at_cid(
        &self,
        _cid: &str,
        _expected_doc_id: Option<&str>,
        collection: &Arc<schema::CollectionVersion>,
        _caller_identity: Option<&Did>,
    ) -> Result<Document> {
        self.note("get_document_at_cid");
        Ok(Document::new((**collection).clone()))
    }

    async fn get_documents_at_cid(
        &self,
        _collection: &Arc<schema::CollectionVersion>,
        _cid: &str,
        _expected_doc_id: Option<&str>,
        _caller_identity: Option<&Did>,
    ) -> Result<Vec<Document>> {
        self.note("get_documents_at_cid");
        Ok(Vec::new())
    }

    async fn get_document_at_anchor(
        &self,
        _collection: &Arc<schema::CollectionVersion>,
        _doc_id: &str,
        _anchor: HistoricalAnchor<'_>,
        _reader: Option<&Did>,
    ) -> Result<AnchoredDocument> {
        self.note("get_document_at_anchor");
        Ok(AnchoredDocument::Absent)
    }
}

/// The set the walk decided: only `A`.
fn decided() -> Arc<DecidedCollections> {
    let mut decided = DecidedCollections::new();
    decided.insert("A");
    Arc::new(decided)
}

/// A collection named `name`, for a read that carries one.
fn collection(name: &str) -> CollectionVersion {
    CollectionVersion::new(
        name,
        "v",
        name,
        vec![FieldDescription::new(
            "1",
            "_docID",
            FieldKind::doc_id(),
            schema::CType::LwwRegister,
        )],
    )
}

fn scoped(fake: &Arc<Recording>) -> ScopedFetcher {
    ScopedFetcher::new(fake.clone(), decided())
}

fn params() -> IndexScanParams {
    IndexScanParams {
        index_name: "idx".into(),
        scan_type: IndexScanType::ExactMatch { values: Vec::new() },
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}

fn assert_refused<T>(result: Result<T>) {
    match result {
        Err(QueryError::AccessRefused(message)) => assert_eq!(
            message,
            "not authorized to perform operation. Permission: get-collection"
        ),
        Err(error) => panic!("expected AccessRefused, got {error}"),
        Ok(_) => panic!("expected AccessRefused, got a value"),
    }
}

#[test]
fn function_scoping_keeps_the_collection_backstop() {
    workers::block_on(async {
        let fake = Arc::new(Recording::new());
        let guarded = scoped(&fake);
        let computing = guarded
            .computing(&crate::function_fields::FunctionFields::named(["value"]))
            .unwrap();
        assert_refused(computing.get_all("B").await);
        let document = || Document::from_json_str("{}", Arc::new(collection("A"))).unwrap();
        assert_refused(computing.compute_function_fields("B", document()).await);
        assert_eq!(fake.methods(), vec!["computing"]);
        computing.get_all("A").await.unwrap();
        let failure = computing
            .compute_function_fields("A", document())
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("guest failed"));
        assert_eq!(
            fake.methods(),
            vec!["computing", "get_all", "compute_function_fields"]
        );
    })
    .unwrap();
}

/// Every guarded read of `B`, a collection the walk did not decide, is refused
/// before it reaches the fetcher: `B` is never read, and neither is anything
/// the refused call would have read on its behalf.
#[test]
fn a_guarded_read_of_an_undecided_collection_never_reaches_the_fetcher() {
    workers::block_on(async {
        let fake = Arc::new(Recording::new());
        let scoped = scoped(&fake);
        let known = RapidHashSet::default();

        assert_refused(scoped.get_all("B").await);
        assert_refused(
            scoped
                .get_all_projected("B", &RapidHashSet::default())
                .await,
        );
        assert_refused(scoped.get_all_with_deleted("B", false).await);
        assert_refused(scoped.stream_all_with_deleted("B", false).await);
        assert_refused(scoped.stream_by_doc_short_ids("B", &[1], false).await);
        assert_refused(scoped.stream_index_scan("B", &params(), false).await);
        assert_refused(scoped.get_by_ids("B", &["id".into()]).await);
        assert_refused(
            scoped
                .get_by_ids_projected("B", &["id".into()], &RapidHashSet::default())
                .await,
        );
        assert_refused(scoped.get_by_field_value("B", "name", "x").await);
        assert_refused(scoped.get_by_index_scan("B", &params()).await);
        assert_refused(scoped.index_prefix_entries("B", "idx", &[]).await);
        assert_refused(scoped.index_entries_outside("B", "idx", &known, 10).await);
        assert_refused(
            scoped
                .get_by_index_prefix_with_values("B", "idx", &[])
                .await,
        );
        assert_refused(scoped.estimate_index_scan("B", &params(), 16).await);
        assert_refused(scoped.estimate_document_scan("B", false, 16).await);
        assert_refused(scoped.search_fulltext_scored("B", "name", "x").await);
        assert_refused(
            scoped
                .search_fulltext_scored_within("B", "name", "x", Some(&[1]))
                .await,
        );
        assert_refused(scoped.index_candidate_short_ids("B", &params()).await);
        assert_refused(scoped.vector_search("B", 0, &[1.0], 1, None).await);
        assert_refused(
            scoped
                .open_raw_collection_stream("B", "v-b", false, false, None)
                .await,
        );
        assert_refused(
            scoped
                .open_raw_index_stream("B", "v-b", &params(), false, false, None)
                .await,
        );

        assert_eq!(fake.methods(), Vec::<&'static str>::new());
    })
    .unwrap();
}

/// A decided read and the exempt reads reach the fetcher: a commit read and
/// `A` itself.
#[test]
fn a_decided_read_and_the_exempt_reads_reach_the_fetcher() {
    workers::block_on(async {
        let fake = Arc::new(Recording::new());
        let scoped = scoped(&fake);

        scoped.get_all("A").await.unwrap();
        scoped
            .get_commits(&CommitsQueryOptions::default())
            .await
            .unwrap();

        assert_eq!(fake.methods(), ["get_all", "get_commits"]);
    })
    .unwrap();
}

/// The journal reads the walk decides per collection are checked against it:
/// `A` is forwarded, `B` refused.
#[test]
fn a_journal_read_is_checked_against_its_collection() {
    workers::block_on(async {
        let fake = Arc::new(Recording::new());
        let scoped = scoped(&fake);
        let reader = DocumentReader {
            context: &defra_core::RequestContext::ambient(),
            acp: &super::super::NoOpDocumentAcp,
            projection: None,
            identity: &acp::Identity::anonymous(),
        };

        scoped
            .get_document_arrivals(
                &DocumentArrivalOptions {
                    collection: "A".into(),
                    after: 0,
                    limit: 10,
                    doc_ids: None,
                },
                &reader,
            )
            .await
            .unwrap();
        scoped
            .get_document_updates(
                &DocumentUpdateOptions {
                    collection: "A".into(),
                    after: 0,
                    limit: 10,
                },
                &reader,
            )
            .await
            .unwrap();
        scoped
            .get_json_conflicts(&JsonConflictOptions {
                collection: "A".into(),
                doc_id: "bae-1".into(),
                field: "json".into(),
            })
            .await
            .unwrap();

        assert_refused(
            scoped
                .get_document_arrivals(
                    &DocumentArrivalOptions {
                        collection: "B".into(),
                        after: 0,
                        limit: 10,
                        doc_ids: None,
                    },
                    &reader,
                )
                .await,
        );
        assert_refused(
            scoped
                .get_document_updates(
                    &DocumentUpdateOptions {
                        collection: "B".into(),
                        after: 0,
                        limit: 10,
                    },
                    &reader,
                )
                .await,
        );
        assert_refused(
            scoped
                .get_json_conflicts(&JsonConflictOptions {
                    collection: "B".into(),
                    doc_id: "bae-1".into(),
                    field: "json".into(),
                })
                .await,
        );

        assert_eq!(
            fake.methods(),
            [
                "get_document_arrivals",
                "get_document_updates",
                "get_json_conflicts"
            ]
        );
    })
    .unwrap();
}

/// A CID or anchor read names its collection, so it is checked like any
/// other, and a view cache read under the wrapper is refused: no view was
/// decided for this request.
#[test]
fn cid_and_anchor_reads_are_checked_and_a_view_cache_read_is_refused() {
    workers::block_on(async {
        let fake = Arc::new(Recording::new());
        let scoped = scoped(&fake);
        let a = Arc::new(collection("A"));
        let b = Arc::new(collection("B"));

        scoped
            .get_document_at_cid("cid", None, &a, None)
            .await
            .unwrap();
        scoped
            .get_documents_at_cid(&a, "cid", None, None)
            .await
            .unwrap();
        scoped
            .get_document_at_anchor(
                &a,
                "bae-1",
                HistoricalAnchor {
                    cid: "cid",
                    doc_id: "bae-1",
                },
                None,
            )
            .await
            .unwrap();

        assert_refused(scoped.get_document_at_cid("cid", None, &b, None).await);
        assert_refused(scoped.get_documents_at_cid(&b, "cid", None, None).await);
        assert_refused(
            scoped
                .get_document_at_anchor(
                    &b,
                    "bae-1",
                    HistoricalAnchor {
                        cid: "cid",
                        doc_id: "bae-1",
                    },
                    None,
                )
                .await,
        );
        assert_refused(scoped.get_view_cache_items(7).await);
        assert_refused(scoped.open_view_cache_stream(7).await);

        assert_eq!(
            fake.methods(),
            [
                "get_document_at_cid",
                "get_documents_at_cid",
                "get_document_at_anchor"
            ]
        );
    })
    .unwrap();
}
