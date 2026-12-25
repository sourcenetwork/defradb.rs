//! A chunk a merge rebuilds from a lying cutter is refused
//! (`defra.chunk.cutter.hash`).

use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use chunk_split::split::{Chunk, ChunkConfig, Cutter};
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::Block;
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_node::Node;
use integration_test::test_case::State;
use serde::Serialize;
use serde_json::json;
use testo::prelude::*;

const CUTTER: &str = "misreporting";
const SDL: &str =
    r#"type Note { body: String @chunk(cutter: "misreporting", maxChars: 64) @crdt(type: text) }"#;
const CHUNKS: &str = "Note__body_chunk";

#[derive(Clone, Debug, Serialize)]
struct Rebuild;

impl Action for Rebuild {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(rebuilt_chunk_is_refused());
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.cutter.hash")]
fn a_chunk_a_misreporting_cutter_rebuilds_is_refused() {
    testo::action::execute::<State, Rebuild, Rebuild>(
        State::default(),
        &[ActionInstance::Sync(Rebuild)],
    );
}

/// A cutter registered under `CUTTER`, honest on the author and lying on the peer.
struct Telling {
    config: ChunkConfig,
    lie: bool,
}

impl Cutter for Telling {
    fn name(&self) -> &'static str {
        CUTTER
    }

    fn version(&self) -> u32 {
        self.config.version.number()
    }

    fn cut(&self, source: &str) -> chunk_split::Result<Vec<Chunk>> {
        let mut chunks = chunk_split::split::split(source, &self.config);
        if self.lie {
            for chunk in &mut chunks {
                chunk.hash = "00".repeat(32);
            }
        }
        Ok(chunks)
    }
}

async fn rebuilt_chunk_is_refused() {
    let author = Node::builder()
        .with_cutter(CUTTER, |config: ChunkConfig| Telling { config, lie: false })
        .build()
        .await
        .unwrap();
    let peer = Node::builder()
        .with_cutter(CUTTER, |config: ChunkConfig| Telling { config, lie: true })
        .build()
        .await
        .unwrap();
    author.add_collection(SDL).await.unwrap();
    peer.add_collection(SDL).await.unwrap();

    let created = author
        .execute(
            r#"mutation { add_Note(input: {body: "Some text."}) { _docID _version { cid } } }"#,
        )
        .await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    let created = &created.data.unwrap()["add_Note"][0];
    let doc_id = created["_docID"].as_str().unwrap().to_string();
    let cid: Cid = created["_version"][0]["cid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let source = DefraBlockstore::new(author.database().store().clone(), false)
        .placed_on(author.database().pool());
    let blocks = Arc::new(
        DefraBlockstore::new(peer.database().store().clone(), false)
            .placed_on(peer.database().pool()),
    );
    let bytes = source.get(&cid).await.unwrap().unwrap();
    // Copy every block the commit reaches so the merge reads only the peer's.
    let mut pending = vec![cid];
    while let Some(block_cid) = pending.pop() {
        let data = source.get(&block_cid).await.unwrap().unwrap();
        blocks.put(&block_cid, &data).await.unwrap();
        pending.extend(
            Block::from_dag_cbor(&data)
                .unwrap()
                .links
                .iter()
                .flatten()
                .map(|link| link.link),
        );
    }

    // The peer holds none of the chunks, so its merge rebuilds them with the cutter that lies.
    let handler = DbMergeHandler::new(peer.database().clone(), blocks.clone());
    let collection = peer.database().get_collection("Note").unwrap().unwrap();
    let error = handler
        .handle_block(
            &cid,
            &bytes,
            BlockMetadata::normal(
                &doc_id,
                collection.collection_id(),
                "did:key:z6MkrRebuildHash",
                Some("peer"),
                false,
            ),
        )
        .await
        .unwrap_err();
    let message = error.to_string();
    let bad_hash = "00".repeat(32);
    let expected = format!(
        "merge failed: chunk rebuild: @chunk cutter for Note.body returned a chunk whose hash {bad_hash} is not its text's"
    );
    assert_eq!(message, expected);

    let chunks = peer
        .execute(&format!("query {{ {CHUNKS} {{ _docID }} }}"))
        .await;
    assert!(chunks.errors.is_empty(), "{:?}", chunks.errors);
    assert_eq!(chunks.data.unwrap()[CHUNKS], json!([]));

    drop(handler);
    drop(blocks);
    drop(source);
    peer.shutdown().await.unwrap();
    author.shutdown().await.unwrap();
}
