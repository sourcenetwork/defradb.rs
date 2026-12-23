//! A chunk whose blocks merge in turns, as a long history does, keeps the ID its writer gave it.

use blockstore::Blockstore as _;
use cid::Cid;
use db::block::builder::{derive_doc_id, write_document_blocks, DocRef};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::Block;
use defra_core::merge::{MergeErrorDisposition, MergeHandler as _, MergeOutcome};
use document::{DocID, Document, NormalValue};

use super::chunk_delete::{add_article, shown, write_chunk_delete};
use super::chunk_forged::EMBEDDED_SDL;
use super::chunk_update_journal::{
    merge_batch_in, merge_outcome, node_with_policy, node_with_sdl, owner, Node, BODY, CHUNKS,
};

/// `node`, merging any history of more than one block in turns.
fn in_turns(mut node: Node) -> Node {
    node.handler =
        DbMergeHandler::new_with_max_merge_depth(node.db.clone(), node.blockstore.clone(), 1);
    node
}

async fn plain() -> Node {
    node_with_policy(false).await
}

/// The only chunk `node` shows: its DocID and its first block.
async fn only_chunk(node: &Node) -> (String, Cid) {
    let data = node
        .run(
            &format!("{{ {CHUNKS} {{ _docID _version {{ cid }} }} }}"),
            Some(owner()),
        )
        .await;
    let rows = data[CHUNKS].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    (
        rows[0]["_docID"].as_str().unwrap().to_string(),
        rows[0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
    )
}

/// Gives `to` every block behind `cid`, merged or not.
async fn copy_history(from: &Node, to: &Node, cid: &Cid) {
    let mut pending = vec![*cid];
    while let Some(cid) = pending.pop() {
        let bytes = from.blockstore.get(&cid).await.unwrap().unwrap();
        let block = Block::from_dag_cbor(&bytes).unwrap();
        to.blockstore.put(&cid, &bytes).await.unwrap();
        pending.extend(block.heads.into_iter().flatten());
        pending.extend(block.links.into_iter().flatten().map(|link| link.link));
    }
}

async fn is_mapped(node: &Node, doc_id: &str) -> bool {
    let txn = node.db.new_txn(true).await.unwrap();
    let found = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc_id)
        .await
        .unwrap();
    txn.force_discard().unwrap();
    found.is_some()
}

fn assert_waits(outcome: MergeOutcome, why: &str) {
    assert!(
        matches!(&outcome, MergeOutcome::Skipped { reason, terminal: false } if reason == why),
        "{outcome:?}"
    );
}

async fn merge_one(from: &Node, to: &Node, cid: Cid, doc_id: &str, batch: bool) -> MergeOutcome {
    if !batch {
        return merge_outcome(from, to, &cid, doc_id).await.unwrap();
    }
    let collection_id = from.chunks().collection_id().to_string();
    merge_batch_in(from, to, &[(cid, doc_id.to_string(), collection_id)])
        .await
        .remove(0)
        .unwrap()
}

async fn a_delete_brings_its_chunk(batch: bool) {
    let author = plain().await;
    let peer = in_turns(plain().await);
    add_article(&author).await;
    let (chunk_id, first) = only_chunk(&author).await;
    let delete = write_chunk_delete(&author, &chunk_id).await;
    copy_history(&author, &peer, &delete).await;

    let outcome = merge_one(&author, &peer, delete, &chunk_id, batch).await;

    assert_waits(outcome, "the chunk's parent commit has not merged here");
    assert!(is_mapped(&peer, &chunk_id).await);
    assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);
    // Unsigned, the same create is the same commit, so it keeps the chunk that waits for it.
    add_article(&peer).await;
    assert_eq!(shown(&peer).await, [chunk_id]);
}

#[test]
fn a_delete_in_turns_brings_its_chunk_under_the_writers_id() {
    workers::block_on(async {
        a_delete_brings_its_chunk(false).await;
        a_delete_brings_its_chunk(true).await;
    })
    .unwrap()
}

#[test]
fn a_delete_in_turns_of_a_chunk_held_here_is_of_that_chunk() {
    workers::block_on(async {
        let author = plain().await;
        let peer = in_turns(plain().await);
        add_article(&author).await;
        add_article(&peer).await;
        let (chunk_id, first) = only_chunk(&author).await;
        let delete = write_chunk_delete(&author, &chunk_id).await;
        copy_history(&author, &peer, &delete).await;

        let outcome = merge_one(&author, &peer, delete, &chunk_id, false).await;

        assert_waits(outcome, "the chunk's parent is live and uses it");
        assert_eq!(shown(&peer).await, [chunk_id]);
        assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);
    })
    .unwrap()
}

/// Writes a block over `chunk`'s stored heads that changes nothing.
async fn rewrite(author: &Node, chunk: &Document, short_id: u64) -> Cid {
    let chunks = author.chunks();
    let modified = ["text".to_string()].into_iter().collect();
    let txn = author.db.new_txn(false).await.unwrap();
    let written = write_document_blocks(
        &txn.blockstore().unwrap(),
        &txn.headstore().unwrap(),
        chunk,
        chunks.schema(),
        DocRef::new(chunks.resolved_root_id(), short_id),
        Some(&modified),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    db::docid::map::set_block_doc_id_mapping(
        &txn.systemstore().unwrap(),
        &written.cid.to_string(),
        &chunk.id().unwrap().to_string(),
    )
    .await
    .unwrap();
    txn.force_commit().await.unwrap();
    written.cid
}

#[test]
fn a_long_history_of_a_chunk_keeps_its_id() {
    workers::block_on(async {
        let author = plain().await;
        let parent = DocID::new_v0_from_seed("a parent no node holds").to_string();
        let source = unknown_source(&author);
        let mut chunk = chunk_of(&author, &parent, &source);
        let (chunk_id, short_id, first) =
            write_first_block(&author, &mut chunk, &parent, &source).await;
        let mut last = first;
        for _ in 0..20 {
            last = rewrite(&author, &chunk, short_id).await;
        }
        let mut peer = plain().await;
        peer.handler =
            DbMergeHandler::new_with_max_merge_depth(peer.db.clone(), peer.blockstore.clone(), 8);
        copy_history(&author, &peer, &last).await;

        let outcome = merge_one(&author, &peer, last, &chunk_id, false).await;

        assert!(outcome.is_merged(), "{outcome:?}");
        assert!(is_mapped(&peer, &chunk_id).await);
        assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);
    })
    .unwrap()
}

/// A CID no article's commit has, for a chunk that waits for it.
pub(super) fn unknown_source(node: &Node) -> String {
    let bytes = node.chunks().version_id().as_bytes().to_vec();
    defra_core::block::generate_cid_from_bytes(&bytes)
        .unwrap()
        .to_string()
}

/// Stores `chunk` on `author` under the ID its fields give, and its first block.
pub(super) async fn write_first_block(
    author: &Node,
    chunk: &mut Document,
    parent: &str,
    source: &str,
) -> (String, u64, Cid) {
    let chunks = author.chunks();
    let hash = chunk
        .get("hash")
        .and_then(NormalValue::as_str)
        .unwrap()
        .to_string();
    let generation = chunks
        .schema()
        .embedding_generation
        .as_deref()
        .unwrap_or("");
    let chunk_id =
        db::chunk::id::chunk_doc_id(chunks.collection_id(), generation, parent, source, &hash)
            .unwrap()
            .to_string();
    let txn = author.db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let short_id = author.db.next_doc_short_id().await.unwrap();
    let written = write_document_blocks(
        &txn.blockstore().unwrap(),
        &txn.headstore().unwrap(),
        chunk,
        chunks.schema(),
        DocRef::new(chunks.resolved_root_id(), short_id),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    db::docid::map::set_doc_id_mapping(
        &systemstore,
        chunks.resolved_root_id(),
        short_id,
        &chunk_id,
    )
    .await
    .unwrap();
    for cid in std::iter::once(&written.cid).chain(&written.field_cids) {
        db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), &chunk_id)
            .await
            .unwrap();
    }
    chunk.set_id(DocID::from_string(&chunk_id).unwrap());
    chunks
        .save_with_datastore(&txn.datastore().unwrap(), chunk, short_id)
        .await
        .unwrap();
    drop(systemstore);
    txn.force_commit().await.unwrap();
    (chunk_id, short_id, written.cid)
}

fn chunk_of(node: &Node, parent: &str, source: &str) -> Document {
    let mut chunk = Document::new(node.chunks().schema_arc());
    for (field, value) in [
        ("_sourceID", parent),
        ("text", BODY),
        ("hash", &db::chunk::hash::text_hash(BODY)),
        ("sourceCID", source),
    ] {
        chunk
            .set(field, NormalValue::String(value.to_string()))
            .unwrap();
    }
    chunk
}

pub(super) fn embedded_chunk(node: &Node, parent: &str, source: &str, vector: f64) -> Document {
    let mut chunk = chunk_of(node, parent, source);
    chunk
        .set("body_v", NormalValue::Float64Array(vec![vector]))
        .unwrap();
    chunk
}

/// A first block whose `_sourceID` and `sourceCID` links point at each
/// other's block names no chunk: it is refused rather than given an ID its
/// fields would give a document.
#[test]
fn a_chunk_first_block_with_its_links_swapped_names_no_chunk() {
    workers::block_on(async {
        let author = plain().await;
        let parent = DocID::new_v0_from_seed("a parent no node holds").to_string();
        let source = unknown_source(&author);
        let mut chunk = chunk_of(&author, &parent, &source);
        let (chunk_id, _, first) = write_first_block(&author, &mut chunk, &parent, &source).await;
        let bytes = author.blockstore.get(&first).await.unwrap().unwrap();
        let block = Block::from_dag_cbor(&bytes).unwrap();
        let links = block
            .links
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|mut link| {
                link.name = match link.name.as_str() {
                    "_sourceID" => "sourceCID".to_string(),
                    "sourceCID" => "_sourceID".to_string(),
                    other => other.to_string(),
                };
                link
            })
            .collect();
        let swapped = Block::new(
            block.delta.clone(),
            block.heads.clone().unwrap_or_default(),
            links,
        );
        let swapped_cid = swapped.generate_cid().unwrap();

        let named = author
            .handler
            .resolve_composite_doc_id(&first, &block, 0)
            .await
            .unwrap();
        let swapped_id = author
            .handler
            .resolve_composite_doc_id(&swapped_cid, &swapped, 0)
            .await;

        assert_eq!(named, chunk_id);
        match swapped_id {
            Err(db::Error::Merge(error)) => match *error {
                db::merge::merge_handler::MergeError::ChunkRejected(reason) => assert!(
                    reason.contains("mismatched field"),
                    "expected a mismatched field refusal, got: {reason}"
                ),
                other => panic!("expected a chunk refusal, got {other:?}"),
            },
            other => panic!("a swapped first block names no chunk, got {other:?}"),
        }
    })
    .unwrap()
}

#[test]
fn a_delete_in_turns_over_two_first_blocks_is_of_one_chunk() {
    workers::block_on(async {
        let parent = DocID::new_v0_from_seed("a parent no node holds").to_string();
        let first = node_with_sdl(EMBEDDED_SDL).await;
        let second = node_with_sdl(EMBEDDED_SDL).await;
        let source = unknown_source(&first);
        let mut on_first = embedded_chunk(&first, &parent, &source, 1.0);
        let mut on_second = embedded_chunk(&second, &parent, &source, 2.0);
        let (chunk_id, _, a) = write_first_block(&first, &mut on_first, &parent, &source).await;
        let (same_id, _, b) = write_first_block(&second, &mut on_second, &parent, &source).await;
        assert_eq!(chunk_id, same_id);
        assert_ne!(a, b);
        let merged = merge_outcome(&second, &first, &b, &chunk_id).await.unwrap();
        assert!(merged.is_merged(), "{merged:?}");
        let delete = write_chunk_delete(&first, &chunk_id).await;

        let peer = in_turns(node_with_sdl(EMBEDDED_SDL).await);
        copy_history(&first, &peer, &delete).await;
        let outcome = merge_one(&first, &peer, delete, &chunk_id, false).await;

        assert_waits(outcome, "the chunk's parent commit has not merged here");
        assert!(is_mapped(&peer, &chunk_id).await);
        for cid in [a, b] {
            assert!(!is_mapped(&peer, &derive_doc_id(&cid)).await);
        }
    })
    .unwrap()
}

#[test]
fn a_chunks_history_in_turns_waits_for_the_fields_that_name_it() {
    workers::block_on(async {
        let author = plain().await;
        let peer = in_turns(plain().await);
        add_article(&author).await;
        let (chunk_id, first) = only_chunk(&author).await;
        let delete = write_chunk_delete(&author, &chunk_id).await;
        // The delete and the first block are here, the first block's fields are not.
        for cid in [first, delete] {
            let bytes = author.blockstore.get(&cid).await.unwrap().unwrap();
            peer.blockstore.put(&cid, &bytes).await.unwrap();
        }

        let error = merge_outcome(&author, &peer, &delete, &chunk_id)
            .await
            .unwrap_err();

        assert_eq!(
            peer.handler.error_disposition(&error),
            MergeErrorDisposition::Retryable,
            "{error:?}"
        );
        assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);

        copy_history(&author, &peer, &delete).await;
        let outcome = merge_outcome(&author, &peer, &delete, &chunk_id)
            .await
            .unwrap();
        assert_waits(outcome, "the chunk's parent commit has not merged here");
        assert!(is_mapped(&peer, &chunk_id).await);
    })
    .unwrap()
}

#[test]
fn a_chunks_history_in_turns_waits_for_its_collection() {
    workers::block_on(async {
        let author = plain().await;
        let peer = in_turns(node_with_sdl("type Unrelated { name: String }").await);
        add_article(&author).await;
        let (chunk_id, first) = only_chunk(&author).await;
        let delete = write_chunk_delete(&author, &chunk_id).await;
        copy_history(&author, &peer, &delete).await;

        let early = merge_outcome(&author, &peer, &delete, &chunk_id).await;

        // Without the collection the first block can't be named, so nothing of it may be kept.
        assert!(
            !matches!(&early, Ok(outcome) if outcome.is_merged() || outcome.is_terminal_skip()),
            "{early:?}"
        );
        assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);
        peer.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Article { body: String @chunk(maxChars: 64) }",
            )
            .await
            .unwrap();
        let outcome = merge_one(&author, &peer, delete, &chunk_id, false).await;
        assert_waits(outcome, "the chunk's parent commit has not merged here");
        assert!(is_mapped(&peer, &chunk_id).await);
        assert!(!is_mapped(&peer, &derive_doc_id(&first)).await);
    })
    .unwrap()
}

#[test]
fn another_nodes_first_block_has_no_readers_until_it_merges() {
    workers::block_on(async {
        let first = node_with_sdl(EMBEDDED_SDL).await;
        let second = node_with_sdl(EMBEDDED_SDL).await;
        // A parent both map, so only the chunk's ID decides.
        let parent = DocID::new_v0_from_seed("a mapped parent").to_string();
        let articles = first.db.get_collection("Article").unwrap().unwrap();
        let txn = first.db.new_txn(false).await.unwrap();
        db::docid::map::set_doc_id_mapping(
            &txn.systemstore().unwrap(),
            articles.resolved_root_id(),
            first.db.next_doc_short_id().await.unwrap(),
            &parent,
        )
        .await
        .unwrap();
        txn.force_commit().await.unwrap();
        let source = unknown_source(&first);
        let mut on_first = embedded_chunk(&first, &parent, &source, 1.0);
        let mut on_second = embedded_chunk(&second, &parent, &source, 2.0);
        let (chunk_id, _, own) = write_first_block(&first, &mut on_first, &parent, &source).await;
        let (_, _, other) = write_first_block(&second, &mut on_second, &parent, &source).await;
        copy_history(&second, &first, &other).await;

        let readers = |cid: Cid| {
            let node = &first;
            async move {
                let bytes = node.blockstore.get(&cid).await.unwrap().unwrap();
                let block = Block::from_dag_cbor(&bytes).unwrap();
                let txn = node.db.new_txn(true).await.unwrap();
                let owners = db::docid::map::resolve_block_doc_ids(
                    &txn.systemstore().unwrap(),
                    &cid,
                    &block,
                )
                .await
                .unwrap()
                .unwrap_or_default();
                let chunks = node.chunks();
                let parents =
                    db::chunk::access::history_parents(&node.db, &txn, chunks.schema(), &owners)
                        .await
                        .unwrap();
                txn.force_discard().unwrap();
                parents
            }
        };
        assert_eq!(readers(own).await, std::slice::from_ref(&parent));
        assert!(readers(other).await.is_empty());

        let merged = merge_outcome(&second, &first, &other, &chunk_id)
            .await
            .unwrap();
        assert!(merged.is_merged(), "{merged:?}");
        assert_eq!(readers(other).await, [parent]);
    })
    .unwrap()
}
