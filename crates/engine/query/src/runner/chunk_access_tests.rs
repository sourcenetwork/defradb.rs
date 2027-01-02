use std::sync::Arc;

use acp::{DocumentACP, LocalDocumentACP, MemoryAcpStore};
use async_trait::async_trait;
use chunk_split::split::{split, ChunkConfig};
use defra_core::doc_id::ParsedDocId;
use document::{DocID, Document, NormalValue};
use identity::Did;
use schema::CollectionVersion;

use crate::doc_stream::DocStream;
use crate::error::Result;
use crate::fetcher::{
    DocFetcher, DocumentArrival, DocumentArrivalOptions, DocumentArrivalPage, DocumentReader,
    FetchByIdsResult,
};
use crate::test_utils::MockFetcher;
use crate::{QueryExecutor, QueryRequest, QueryRunner};

const CHUNKS: &str = "Article__body_chunk";
const BODY: &str = "Some text.";
/// A DocID that is not the article's own, which the lookup finds it by.
const OTHER_DOC_ID: &str = "bae-11111111-1111-5111-8111-111111111111";

/// How a chunk's link writes its article's DocID.
type Link = fn(&str) -> String;

/// Documents in memory, with every stored chunk on the arrival journal.
struct Store {
    docs: MockFetcher,
    parent_id: String,
    chunk_ids: Vec<String>,
}

#[async_trait]
impl DocFetcher for Store {
    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        self.docs.get_all(collection_name).await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.docs
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.docs
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> Result<FetchByIdsResult> {
        // The node's lookup takes any spelling of a DocID, and may find a
        // document by a DocID that is not its own.
        let doc_ids: Vec<String> = doc_ids
            .iter()
            .map(|id| match id.as_str() {
                OTHER_DOC_ID => self.parent_id.clone(),
                id => ParsedDocId::canonical_text(id).into_owned(),
            })
            .collect();
        self.docs.get_by_ids(collection_name, &doc_ids).await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        self.docs
            .get_by_field_value(collection_name, field_name, value)
            .await
    }

    async fn get_document_arrivals(
        &self,
        _options: &DocumentArrivalOptions,
        _reader: &DocumentReader<'_>,
    ) -> Result<DocumentArrivalPage> {
        let entries: Vec<DocumentArrival> = self
            .chunk_ids
            .iter()
            .enumerate()
            .map(|(cursor, doc_id)| DocumentArrival {
                cursor: cursor as u64 + 1,
                doc_id: doc_id.clone(),
            })
            .collect();
        let head = entries.len() as u64;
        Ok(DocumentArrivalPage {
            head,
            next: head,
            entries,
        })
    }
}

fn collections() -> Vec<CollectionVersion> {
    crate::parse_sdl("type Article { body: String @chunk(maxChars: 64) }").unwrap()
}

/// A live article with one chunk of its text, read with `known` collections.
fn runner(known: Vec<CollectionVersion>) -> (QueryRunner, String) {
    let (runner, chunk_id, _) = runner_linked(known, str::to_owned);
    (runner, chunk_id)
}

/// [`runner`] with the chunk's link written as `link` writes the article's
/// DocID, which is returned too.
fn runner_linked(known: Vec<CollectionVersion>, link: Link) -> (QueryRunner, String, String) {
    let all = collections();
    let (articles, chunks) = (&all[0], &all[1]);
    let chunked = &articles.chunked_fields[0];
    let config = ChunkConfig::new(
        chunked.splitter_version,
        chunked.max_chars as usize,
        chunked.overlap as usize,
    )
    .unwrap();
    let piece = split(BODY, &config).remove(0);

    let docs = MockFetcher::new();
    let parent_id = DocID::new_v0_from_seed("parent");
    let mut parent = Document::new(articles.clone());
    parent.set_id(parent_id.clone());
    parent
        .set("body", NormalValue::String(BODY.into()))
        .unwrap();
    docs.add_doc(&articles.name, parent);
    let chunk_id = DocID::new_v0_from_seed("chunk");
    let mut chunk = Document::new(chunks.clone());
    chunk.set_id(chunk_id.clone());
    for (field, value) in [
        ("_sourceID", link(&parent_id.to_string())),
        ("text", piece.text),
        ("hash", piece.hash),
    ] {
        chunk.set(field, NormalValue::String(value)).unwrap();
    }
    docs.add_doc(CHUNKS, chunk);

    let store = Store {
        docs,
        parent_id: parent_id.to_string(),
        chunk_ids: vec![chunk_id.to_string()],
    };
    (
        QueryRunner::new(store, known),
        chunk_id.to_string(),
        parent_id.to_string(),
    )
}

/// The chunks `caller` is shown, listed and on the arrival journal.
async fn shown(
    runner: &QueryRunner,
    caller: Option<Did>,
) -> (serde_json::Value, serde_json::Value) {
    let mut found = Vec::new();
    for query in [
        format!("{{ {CHUNKS} {{ _docID }} }}"),
        format!(r#"{{ _documentArrivals(collection: "{CHUNKS}") {{ entries {{ docID }} }} }}"#),
    ] {
        let response = runner
            .execute(QueryRequest::new(&query).with_identity(caller.clone()))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        found.push(response.data.unwrap());
    }
    let arrivals = found.pop().unwrap()["_documentArrivals"]["entries"].clone();
    let listed = found.pop().unwrap()[CHUNKS].clone();
    (listed, arrivals)
}

/// The DocIDs `entries` name under `key`.
fn ids(entries: &serde_json::Value, key: &str) -> Vec<String> {
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry[key].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_chunk_shows_when_its_parent_collection_resolves() {
    workers::block_on(async {
        let (runner, chunk_id) = runner(collections());
        let (listed, arrivals) = shown(&runner, None).await;
        assert_eq!(listed, serde_json::json!([{ "_docID": chunk_id }]));
        assert_eq!(arrivals, serde_json::json!([{ "docID": chunk_id }]));
    })
    .unwrap()
}

#[test]
fn a_runner_given_other_cutters_starts_with_a_fresh_cut_cache() {
    workers::block_on(async {
        let (runner, _) = runner(collections());
        shown(&runner, None).await;
        let cached = runner.chunk_cut_stats();
        assert!(cached.misses > 0, "{cached:?}");

        let others = runner
            .clone()
            .with_cutters(chunk_split::split::Cutters::default());
        assert_eq!(
            others.chunk_cut_stats(),
            crate::plan::ChunkCutStats::default(),
            "a cut cached under the cutters the runner no longer has is dropped"
        );
    })
    .unwrap()
}

#[test]
fn a_chunk_whose_parent_collection_does_not_resolve_is_hidden() {
    workers::block_on(async {
        let chunks_only = collections().into_iter().skip(1).collect();
        let (runner, _) = runner(chunks_only);
        let (listed, arrivals) = shown(&runner, None).await;
        assert_eq!(listed, serde_json::json!([]));
        assert_eq!(arrivals, serde_json::json!([]));
    })
    .unwrap()
}

/// A chunk linked as `link` writes its article's DocID is shown to the
/// article's owner and granted reader, and to nobody else.
async fn assert_read_under_the_parents_access(link: Link) {
    const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    let mut known = collections();
    known[0].policy = Some(schema::PolicyDescription::new("policy", "articles"));
    let (runner, chunk_id, parent_id) = runner_linked(known, link);
    let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
    let owner = Did::new(OWNER).unwrap();
    let reader = Did::new("did:key:z6MkfDbWgu6PsKjEzQqNN2qS4o9J9JrA4bAr4wVHy29zPUWg").unwrap();
    let stranger = Did::new("did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp").unwrap();
    acp.register_doc_object(&owner, "policy", "articles", &parent_id, &[])
        .await
        .unwrap();
    acp.add_actor_relationship(
        &owner,
        &reader,
        "policy",
        "articles",
        &parent_id,
        "reader",
        &[],
    )
    .await
    .unwrap();
    let runner = runner.with_acp(acp);

    for (caller, expected) in [
        (None, Vec::new()),
        (Some(stranger), Vec::new()),
        (Some(owner), vec![chunk_id.clone()]),
        (Some(reader), vec![chunk_id]),
    ] {
        let (listed, arrivals) = shown(&runner, caller).await;
        assert_eq!(ids(&listed, "_docID"), expected);
        assert_eq!(ids(&arrivals, "docID"), expected);
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn a_chunk_linked_by_a_spelling_is_read_under_its_parents_access() {
    workers::block_on(assert_read_under_the_parents_access(|id| {
        id.to_ascii_uppercase().replacen("BAE-", "bae-", 1)
    }))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn a_chunk_linked_by_another_doc_id_is_read_under_its_parents_access() {
    workers::block_on(assert_read_under_the_parents_access(|_| {
        OTHER_DOC_ID.to_owned()
    }))
    .unwrap()
}
