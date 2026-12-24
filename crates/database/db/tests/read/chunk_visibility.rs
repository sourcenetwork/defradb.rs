//! Every read surface shows a chunk only to a reader of its live parent, under
//! a published policy whose log the node judges ([`crate::common::logged`]).

use serde_json::{json, Value};

use crate::common::logged::{Logged, OWNER, READERS, STRANGER};

const SDL: &str = r#"type Article @policy(id: "{policy}", resource: "doc") {
    body: String @chunk(maxChars: 64)
}"#;
const CHUNKS: &str = "Article__body_chunk";
const BODY: &str = "A short story.";
const SHARED: &str = "A shared opening sentence that both of these articles begin with.";

/// A key the owner grants `reader` on an article.
const READER: u8 = 3;

/// Nobody, and an identity no grant names.
const READERS_WITHOUT_GRANT: [Option<u8>; 2] = [None, Some(STRANGER)];

async fn node() -> Logged {
    Logged::new(READERS, SDL).await
}

async fn article(node: &Logged, byte: u8, body: &str) -> String {
    node.add("Article", &format!(r#"{{body: "{body}"}}"#), byte)
        .await
}

fn doc_ids(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["_docID"].as_str().unwrap().to_string())
        .collect()
}

async fn chunks(node: &Logged, reader: Option<u8>) -> Vec<String> {
    let data = node
        .run(&format!("{{ {CHUNKS} {{ _docID }} }}"), reader)
        .await;
    doc_ids(&data[CHUNKS])
}

async fn commits(node: &Logged, chunk: &str, reader: Option<u8>) -> usize {
    let data = node
        .run(
            &format!(r#"{{ _commits(docID: "{chunk}") {{ cid }} }}"#),
            reader,
        )
        .await;
    data["_commits"].as_array().unwrap().len()
}

async fn at_version(node: &Logged, cid: &str, reader: Option<u8>) -> Vec<String> {
    let data = node
        .run(
            &format!(r#"{{ {CHUNKS}(cid: "{cid}") {{ _docID }} }}"#),
            reader,
        )
        .await;
    doc_ids(&data[CHUNKS])
}

async fn arrivals(node: &Logged, reader: Option<u8>) -> Vec<String> {
    let data = node
        .run(
            &format!(
                r#"{{ _documentArrivals(collection: "{CHUNKS}") {{ entries {{ docID }} }} }}"#
            ),
            reader,
        )
        .await;
    data["_documentArrivals"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["docID"].as_str().unwrap().to_string())
        .collect()
}

/// The owner's article, its one chunk and that chunk's head CID.
async fn one_chunk(node: &Logged) -> (String, String, String) {
    let parent = article(node, OWNER, BODY).await;
    let data = node
        .run(
            &format!("{{ {CHUNKS} {{ _docID _version {{ cid }} }} }}"),
            Some(OWNER),
        )
        .await;
    let chunk = data[CHUNKS][0]["_docID"].as_str().unwrap().to_owned();
    let cid = data[CHUNKS][0]["_version"][0]["cid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(doc_ids(&data[CHUNKS]), std::slice::from_ref(&chunk));
    (parent, chunk, cid)
}

#[test]
fn a_chunk_query_shows_chunks_only_while_the_reader_may_read_the_live_parent() {
    workers::block_on(async {
        let node = node().await;
        let (parent, chunk, _) = one_chunk(&node).await;
        let query = format!("{{ {CHUNKS} {{ _docID }} }}");

        // The gate's fields are scanned for it but never returned.
        assert_eq!(
            node.run(&query, Some(OWNER)).await[CHUNKS],
            json!([{ "_docID": chunk }])
        );
        for reader in READERS_WITHOUT_GRANT.into_iter().chain([Some(READER)]) {
            assert!(chunks(&node, reader).await.is_empty(), "{reader:?}");
        }

        node.grant("Article", &parent, "reader", OWNER, READER)
            .await;
        assert_eq!(
            chunks(&node, Some(READER)).await,
            std::slice::from_ref(&chunk)
        );
        node.revoke("Article", &parent, "reader", OWNER, READER)
            .await;
        assert!(chunks(&node, Some(READER)).await.is_empty());

        node.delete("Article", &parent, OWNER).await;
        assert!(chunks(&node, Some(OWNER)).await.is_empty());
    })
    .unwrap()
}

#[test]
fn chunks_of_two_parents_are_decided_per_parent() {
    workers::block_on(async {
        let node = node().await;
        let other = STRANGER;
        let mine = article(&node, OWNER, &format!("{SHARED} Mine goes on.")).await;
        let theirs = article(&node, other, &format!("{SHARED} Theirs goes on.")).await;
        let of = |parent: &str, reader: u8| {
            let (node, parent) = (&node, parent.to_owned());
            async move {
                let data = node
                    .run(
                        &format!(
                            r#"{{ {CHUNKS}(filter: {{_sourceID: {{_eq: "{parent}"}}}}) {{ _docID }} }}"#
                        ),
                        Some(reader),
                    )
                    .await;
                doc_ids(&data[CHUNKS])
            }
        };
        let my_chunks = of(&mine, OWNER).await;
        let their_chunks = of(&theirs, other).await;
        assert!(!my_chunks.is_empty() && !their_chunks.is_empty());
        assert!(of(&theirs, OWNER).await.is_empty());
        assert!(of(&mine, other).await.is_empty());

        for (reader, own, others) in [
            (OWNER, &my_chunks, &their_chunks),
            (other, &their_chunks, &my_chunks),
        ] {
            for surface in [chunks(&node, Some(reader)).await, arrivals(&node, Some(reader)).await] {
                assert!(own.iter().all(|chunk| surface.contains(chunk)), "{surface:?}");
                assert!(!others.iter().any(|chunk| surface.contains(chunk)), "{surface:?}");
            }
        }
        // Both first chunks are the shared sentence, so only the parent tells them apart.
        let hash = |reader| {
            let node = &node;
            async move {
                node.run(&format!("{{ {CHUNKS} {{ hash }} }}"), Some(reader))
                    .await[CHUNKS][0]["hash"]
                    .clone()
            }
        };
        assert_eq!(hash(OWNER).await, hash(other).await);
    })
    .unwrap()
}

#[test]
fn a_chunk_count_counts_only_chunks_the_reader_may_read() {
    workers::block_on(async {
        let node = node().await;
        one_chunk(&node).await;
        let count = |reader: Option<u8>| {
            let node = &node;
            async move {
                node.run(&format!("{{ COUNT({CHUNKS}: {{}}) }}"), reader)
                    .await["COUNT"]
                    .clone()
            }
        };
        assert_eq!(count(Some(OWNER)).await, 1);
        for reader in READERS_WITHOUT_GRANT {
            assert_eq!(count(reader).await, 0, "{reader:?}");
        }
    })
    .unwrap()
}

#[test]
fn a_chunk_query_with_its_version_shows_only_to_a_reader_of_its_parent() {
    workers::block_on(async {
        let node = node().await;
        let (_, chunk, _) = one_chunk(&node).await;
        let query = format!("{{ {CHUNKS} {{ _docID _version {{ cid }} }} }}");

        let shown = node.run(&query, Some(OWNER)).await;
        assert_eq!(doc_ids(&shown[CHUNKS]), [chunk]);
        assert!(!shown[CHUNKS][0]["_version"].as_array().unwrap().is_empty());
        for reader in READERS_WITHOUT_GRANT {
            assert!(doc_ids(&node.run(&query, reader).await[CHUNKS]).is_empty());
        }
    })
    .unwrap()
}

#[test]
fn a_chunk_filtered_on_its_indexed_fields_still_needs_its_parents_reader() {
    workers::block_on(async {
        let node = node().await;
        let (parent, chunk, _) = one_chunk(&node).await;
        let all = node
            .run(&format!("{{ {CHUNKS} {{ hash text }} }}"), Some(OWNER))
            .await;
        let (hash, text) = (&all[CHUNKS][0]["hash"], &all[CHUNKS][0]["text"]);
        let query = format!(
            r#"{{ {CHUNKS}(filter: {{_sourceID: {{_eq: "{parent}"}}, hash: {{_eq: {hash}}}}}) {{ _docID _sourceID text hash }} }}"#
        );

        assert_eq!(
            node.run(&query, Some(OWNER)).await[CHUNKS],
            json!([{"_docID": chunk, "_sourceID": parent, "text": text, "hash": hash}])
        );
        for reader in READERS_WITHOUT_GRANT {
            assert!(doc_ids(&node.run(&query, reader).await[CHUNKS]).is_empty());
        }
    })
    .unwrap()
}

#[test]
fn a_chunk_block_is_served_signed_only_to_a_reader_of_its_parent() {
    workers::block_on(async {
        let node = node().await;
        let (parent, _, cid) = one_chunk(&node).await;
        let signed = |reader: Option<u8>| {
            let (node, cid) = (&node, cid.clone());
            async move {
                db::block::verify::authorized_signed_block_bytes_as(
                    &defra_core::RequestContext::default(),
                    &node.db,
                    node.acp.as_ref(),
                    &cid,
                    &acp::Identity::from(reader.map(crate::common::logged::did)),
                )
                .await
                .map(|_| ())
            }
        };

        signed(Some(OWNER)).await.unwrap();
        for reader in READERS_WITHOUT_GRANT {
            let denied = signed(reader).await.unwrap_err();
            assert!(
                denied.to_string().contains("missing permission"),
                "{denied}"
            );
        }
        // Blocks are history, so a deleted parent's reader still gets them.
        node.delete("Article", &parent, OWNER).await;
        signed(Some(OWNER)).await.unwrap();
    })
    .unwrap()
}

#[test]
fn a_chunks_commits_show_only_to_a_reader_of_its_live_parent() {
    workers::block_on(async {
        let node = node().await;
        let (parent, chunk, _) = one_chunk(&node).await;

        assert!(commits(&node, &chunk, Some(OWNER)).await > 0);
        for reader in READERS_WITHOUT_GRANT {
            assert_eq!(commits(&node, &chunk, reader).await, 0);
        }
        node.delete("Article", &parent, OWNER).await;
        assert_eq!(commits(&node, &chunk, Some(OWNER)).await, 0);
    })
    .unwrap()
}

#[test]
fn a_chunk_at_a_version_shows_only_to_a_reader_of_its_live_parent() {
    workers::block_on(async {
        let node = node().await;
        let (parent, chunk, cid) = one_chunk(&node).await;

        assert_eq!(at_version(&node, &cid, Some(OWNER)).await, [chunk]);
        for reader in READERS_WITHOUT_GRANT {
            assert!(at_version(&node, &cid, reader).await.is_empty());
        }
        node.delete("Article", &parent, OWNER).await;
        assert!(at_version(&node, &cid, Some(OWNER)).await.is_empty());
    })
    .unwrap()
}

#[test]
fn a_chunks_arrival_shows_only_to_a_reader_of_its_parent() {
    workers::block_on(async {
        let node = node().await;
        let (_, chunk, _) = one_chunk(&node).await;

        assert_eq!(arrivals(&node, Some(OWNER)).await, [chunk]);
        for reader in READERS_WITHOUT_GRANT {
            assert!(arrivals(&node, reader).await.is_empty());
        }
    })
    .unwrap()
}

#[test]
fn a_chunk_query_can_be_explained() {
    workers::block_on(async {
        let node = node().await;
        one_chunk(&node).await;
        for explain in ["@explain", "@explain(type: execute)"] {
            let plan = node
                .run(
                    &format!("query {explain} {{ {CHUNKS} {{ _docID }} }}"),
                    Some(OWNER),
                )
                .await;
            assert!(plan["explain"]["executionErrors"].is_null(), "{plan}");
            assert!(plan.to_string().contains("permissionFilterNode"), "{plan}");
        }
    })
    .unwrap()
}

#[test]
fn a_parent_edit_hides_the_old_chunk_and_shows_the_new_one() {
    workers::block_on(async {
        let node = node().await;
        let (parent, old, _) = one_chunk(&node).await;
        node.update("Article", &parent, r#"{body: "A new short story."}"#, OWNER)
            .await;
        let shown = chunks(&node, Some(OWNER)).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_ne!(shown[0], old);
        assert_eq!(commits(&node, &old, Some(OWNER)).await, 0);
        assert!(commits(&node, &shown[0], Some(OWNER)).await > 0);
    })
    .unwrap()
}

/// An app read validator that governs only `collection` and refuses every
/// read.
struct Refuse(&'static str);

#[async_trait::async_trait]
impl query::access_hooks::ReadValidator for Refuse {
    fn governs(&self, collection: &schema::CollectionVersion) -> bool {
        collection.name == self.0
    }

    async fn may_read(
        &self,
        _request: &query::access_hooks::ReadRequest<'_>,
    ) -> query::Result<bool> {
        Ok(false)
    }
}

/// `query` as the owner, with `validator` installed.
async fn run_refused(node: &Logged, collection: &'static str, query: &str) -> Value {
    use query::QueryExecutor as _;
    let runner = query::QueryRunner::with_arc_registry_and_provider(
        db::LensedAutoCommitFetcher::new(node.db.clone()),
        db::DbCollectionProvider::new_arc(node.db.clone()),
        std::sync::Arc::new(db::DbTransactionRegistry::new(node.db.clone())),
    )
    .with_mutator(std::sync::Arc::new(db::AutoCommitMutator::new(
        node.db.clone(),
    )))
    .with_acp(node.acp.clone())
    .with_read_validator(std::sync::Arc::new(Refuse(collection)));
    crate::common::logged::data(
        query,
        runner
            .execute(crate::common::logged::request(query, Some(OWNER)))
            .await,
    )
}

/// The parent's app validator hides its chunks from the parent's owner, and
/// so does the chunk collection's own.
#[test]
fn an_app_validator_of_the_parent_or_of_the_chunks_hides_them() {
    workers::block_on(async {
        let node = node().await;
        let (_, chunk, _) = one_chunk(&node).await;
        assert_eq!(
            chunks(&node, Some(OWNER)).await,
            std::slice::from_ref(&chunk)
        );
        for governed in ["Article", CHUNKS] {
            let listed =
                run_refused(&node, governed, &format!("{{ {CHUNKS} {{ _docID }} }}")).await;
            assert!(doc_ids(&listed[CHUNKS]).is_empty(), "{governed}");
            let history = run_refused(
                &node,
                governed,
                &format!(r#"{{ _commits(docID: "{chunk}") {{ cid }} }}"#),
            )
            .await;
            assert!(
                history["_commits"].as_array().unwrap().is_empty(),
                "{governed}"
            );
        }
        let updates = run_refused(
            &node,
            CHUNKS,
            &format!(r#"{{ _documentUpdates(collection: "{CHUNKS}") {{ entries {{ docID }} }} }}"#),
        )
        .await;
        assert!(updates["_documentUpdates"]["entries"]
            .as_array()
            .unwrap()
            .is_empty());
    })
    .unwrap()
}
