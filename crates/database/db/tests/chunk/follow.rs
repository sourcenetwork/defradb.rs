//! A document sync of a parent sends only the chunks of its current text that
//! a peer can't make itself.

use db::chunk::split::split;
use db::merge::head_provider::DbHeadProvider;
use document::NormalValue;
use p2p::sync::DocumentHeadProvider;
use query::mutator::{DerivedWrite, DocMutator};
use rapidhash::RapidHashSet;

use super::sync::{article, book, setup, text_of, update_body, CHUNKS, CONFIG};

/// Creates an article whose body is encrypted, so a peer can't make its chunks.
async fn create_encrypted(
    mutator: &db::AutoCommitMutator,
    text: &str,
) -> query::mutator::CreateResult {
    defra_core::encryption::set_encryption_config(Some(defra_core::encryption::EncryptionConfig {
        encrypt_doc: false,
        encrypt_fields: vec!["body".to_string()],
    }));
    let created = mutator.create("Article", article("t", text)).await;
    defra_core::encryption::set_encryption_config(None);
    created.unwrap()
}

fn hash_of(write: &DerivedWrite) -> String {
    write
        .document
        .as_ref()
        .and_then(|doc| doc.get("hash"))
        .and_then(NormalValue::as_str)
        .expect("chunk hash")
        .to_string()
}

#[test]
fn an_edited_parent_follows_only_its_current_chunks() {
    workers::block_on(async {
        let (mutator, db, _keep) = setup().await;
        let mut paras = book();
        let created = create_encrypted(&mutator, &text_of(&paras)).await;
        let mut written = created.derived;
        for edit in 0..4 {
            paras[edit * 3] = format!("Edit {edit} rewrites this paragraph.");
            written.extend(
                update_body(&mutator, &created.doc_id, &text_of(&paras))
                    .await
                    .derived,
            );
        }
        let current = text_of(&paras);
        let current_hashes: RapidHashSet<String> = split(&current, &CONFIG)
            .into_iter()
            .map(|chunk| chunk.hash)
            .collect();
        let mut expected: Vec<String> = written
            .iter()
            .filter(|write| write.document.is_some())
            .filter(|write| current_hashes.contains(&hash_of(write)))
            .map(|write| write.doc_id.to_string())
            .collect();
        expected.sort();
        let made = written.iter().filter(|w| w.document.is_some()).count();
        assert!(made > expected.len(), "the edits replaced some chunks");

        let provider = DbHeadProvider::new(db);
        let mut followers = provider
            .following_doc_ids(&created.doc_id.to_string())
            .await
            .unwrap();
        followers.sort();
        assert_eq!(followers, expected);
    })
    .unwrap()
}

#[test]
fn a_deleted_parent_follows_nothing() {
    workers::block_on(async {
        let (mutator, db, _keep) = setup().await;
        let created = create_encrypted(&mutator, &text_of(&book())).await;
        let provider = DbHeadProvider::new(db);
        let parent = created.doc_id.to_string();
        assert_eq!(
            provider.following_doc_ids(&parent).await.unwrap().len(),
            created.derived.len()
        );

        mutator.delete("Article", &created.doc_id).await.unwrap();

        for write in &created.derived {
            assert!(!mutator.exists(CHUNKS, &write.doc_id).await.unwrap());
        }
        assert!(provider
            .following_doc_ids(&parent)
            .await
            .unwrap()
            .is_empty());
        assert!(provider
            .following_doc_ids("bae-00000000-0000-0000-0000-000000000000")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.chunk.cutter.hash")]
fn a_parent_whose_cutter_misreports_its_hash_fails_the_sync() {
    workers::block_on(async {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        use chunk_split::split::{Chunk, ChunkConfig, Cutter, Cutters, Registration};
        use db::database::DB;
        use db::DbOptions;
        use document::Document;
        use storage::RegolithStore;

        struct Misreporting {
            config: ChunkConfig,
            lie: Arc<AtomicBool>,
        }

        impl Cutter for Misreporting {
            fn name(&self) -> &'static str {
                "misreporting"
            }

            fn version(&self) -> u32 {
                self.config.version.number()
            }

            fn cut(&self, source: &str) -> Vec<Chunk> {
                let mut chunks = chunk_split::split::split(source, &self.config);
                if self.lie.load(Ordering::SeqCst) {
                    for chunk in &mut chunks {
                        chunk.hash = "00".repeat(32);
                    }
                }
                chunks
            }
        }

        const SDL: &str = r#"
            type Article {
                title: String
                body: String @chunk(cutter: "misreporting", maxChars: 64)
            }
        "#;

        let lie = Arc::new(AtomicBool::new(false));
        let registered = Arc::clone(&lie);
        let cutters = Cutters::new([Registration::new(
            "misreporting",
            move |config: ChunkConfig| Misreporting {
                config,
                lie: Arc::clone(&registered),
            },
        )])
        .unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(
            DB::from_arc_with_options(store, DbOptions::default().with_cutters(cutters)).unwrap(),
        );
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let collection = db.get_collection("Article").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("title", NormalValue::String("t".into())).unwrap();
        doc.set("body", NormalValue::String(text_of(&book())))
            .unwrap();

        let mutator = db::AutoCommitMutator::new(Arc::clone(&db));
        defra_core::encryption::set_encryption_config(Some(
            defra_core::encryption::EncryptionConfig {
                encrypt_doc: false,
                encrypt_fields: vec!["body".to_string()],
            },
        ));
        let created = mutator.create("Article", doc).await;
        defra_core::encryption::set_encryption_config(None);
        let created = created.unwrap();

        lie.store(true, Ordering::SeqCst);
        let error = DbHeadProvider::new(db)
            .following_doc_ids(&created.doc_id.to_string())
            .await
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("@chunk cutter for Article.body returned a chunk whose hash"),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
fn a_plain_parent_follows_nothing_since_a_peer_makes_its_chunks() {
    workers::block_on(async {
        let (mutator, db, _keep) = setup().await;
        let created = mutator
            .create("Article", article("t", &text_of(&book())))
            .await
            .unwrap();
        assert!(!created.derived.is_empty());

        let followers = DbHeadProvider::new(db)
            .following_doc_ids(&created.doc_id.to_string())
            .await
            .unwrap();

        assert!(followers.is_empty(), "{followers:?}");
    })
    .unwrap()
}

/// The chunks of an encrypted body are ones a peer can't make, so a shared
/// parent names them; a local-only parent names nothing.
#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn a_local_only_parent_follows_nothing() {
    workers::block_on(async {
        for (directive, local) in [("@local", true), ("", false)] {
            let store = std::sync::Arc::new(storage::RegolithStore::in_memory().unwrap());
            let db = std::sync::Arc::new(db::DB::from_arc(store).unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                &format!(
                    "type Article {directive} {{ title: String body: String @chunk(maxChars: 64) }}"
                ),
            )
            .await
            .unwrap();
            let parent = db.get_collection("Article").unwrap().unwrap();
            let mut doc = document::Document::new(parent.schema_arc());
            doc.set("body", NormalValue::String(text_of(&book())))
                .unwrap();
            let context = defra_core::RequestContext::ambient().with_encryption(Some(
                defra_core::encryption::EncryptionConfig {
                    encrypt_doc: false,
                    encrypt_fields: vec!["body".to_string()],
                },
            ));
            let created = db::AutoCommitMutator::new(std::sync::Arc::clone(&db))
                .create_as(&context, "Article", doc)
                .await
                .unwrap();
            assert!(!created.derived.is_empty());

            let followers = DbHeadProvider::new(db)
                .following_doc_ids(&created.doc_id.to_string())
                .await
                .unwrap();

            let expected = if local { 0 } else { created.derived.len() };
            assert_eq!(followers.len(), expected, "{directive}: {followers:?}");
        }
    })
    .unwrap()
}
