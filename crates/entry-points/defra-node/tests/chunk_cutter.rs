//! A `@chunk` cutter a provider outside the node registers on the node builder
//! (`defra.chunk.cutter.interface`), and a node without it.

use chunk_split::split::{Chunk, ChunkConfig, Cutter};
use defra_node::Node;
use serde_json::json;

/// The name the word cutter is registered and declared under.
const WORDS: &str = "words";

const SDL: &str = r#"type Note { body: String @chunk(cutter: "words", maxChars: 64) }"#;

/// A cutter outside the node: it cuts at every space, a word a chunk.
struct WordCutter {
    version: u32,
}

impl Cutter for WordCutter {
    fn name(&self) -> &'static str {
        WORDS
    }

    fn version(&self) -> u32 {
        self.version
    }

    fn cut(&self, source: &str) -> chunk_split::Result<Vec<Chunk>> {
        let mut chunks = Vec::new();
        let mut start = 0;
        for word in source.split(' ') {
            let end = start + word.chars().count();
            chunks.push(Chunk {
                start,
                end,
                text: word.to_string(),
                hash: chunk_split::hash::text_hash(word),
            });
            start = end + 1;
        }
        Ok(chunks)
    }
}

/// A node built with the word cutter cuts the field that names it.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.interface")]
fn a_field_cuts_with_the_cutter_the_node_registers() {
    workers::block_on(async {
        let node = Node::builder()
            .with_cutter(WORDS, |config: ChunkConfig| WordCutter {
                version: config.version.number(),
            })
            .build()
            .await
            .unwrap();
        node.add_collection(SDL).await.unwrap();
        let created = node
            .execute(r#"mutation { add_Note(input: {body: "Some text."}) { _docID } }"#)
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let read = node
            .execute("query { Note__body_chunk { text hash } }")
            .await;
        assert!(!read.has_errors(), "{:?}", read.errors);
        assert_eq!(
            read.data.unwrap()["Note__body_chunk"],
            json!([
                {
                    "text": "Some",
                    "hash": "dadbbb9327c711e4b626f7820fb299871d23d6020683bbd1e08d37e0246c7e90",
                },
                {
                    "text": "text.",
                    "hash": "3d7de60a233c1b634b36e59be1c61c439b5277931e8617735b29b5b9a1dbb150",
                },
            ])
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// A node built without it refuses the definition, naming the cutters it has.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.interface")]
fn a_node_without_the_cutter_refuses_the_definition() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let refused = node.add_collection(SDL).await.unwrap_err();
        let message = refused.to_string();
        assert!(
            message.contains(
                "@chunk cutter 'words' is not provided by this node, which provides 'text'"
            ),
            "{message}"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// Two cutters under one name fail the build, as a cutter reporting another
/// name than it registered under does.
#[test]
#[mantra_macros::req_test("defra.chunk.cutter.interface")]
fn a_cutter_registered_twice_fails_the_build() {
    workers::block_on(async {
        let words = |config: ChunkConfig| WordCutter {
            version: config.version.number(),
        };
        let twice = Node::builder()
            .with_cutter(WORDS, words)
            .with_cutter(WORDS, words)
            .build()
            .await;
        assert!(matches!(
            twice,
            Err(defra_node::Error::CustomCutter(
                chunk_split::Error::Cutters(chunk_split::split::RegistryError::Duplicate { .. })
            ))
        ));
    })
    .unwrap()
}
