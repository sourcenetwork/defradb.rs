//! Low-level merge tests for chunk embedding switch definition validation
//! and exact-version generation-scoped chunk identity resolution.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use blockstore::Blockstore as _;
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler, MergeOutcome};
use defra_core::{
    Block, ChunkOfDelta, CollectionDefinitionDeltaPayload, CompositeDeltaPayload, CrdtDelta,
    DAGLink, FieldDefinitionDeltaPayload, LwwDeltaPayload, RequestContext, VectorEmbeddingDelta,
    VectorIndexDimensionsDelta,
};
use document::NormalValue;
use schema::CollectionVersion;
use serde_json::{json, Value};

use super::chunk_definition::{node, sync_definition, Node};
use crate::common::http::HttpServer;

const EMBEDDED_SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk(maxChars: 64)
        body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "http://127.0.0.1:1") @index(vector: {dimensions: 3})
    }
"#;

async fn setup_embedded_nodes() -> (Node, Node, CollectionVersion) {
    let author = node();
    let created = author
        .db
        .add_collection(&RequestContext::ambient(), EMBEDDED_SDL)
        .await
        .unwrap();
    let peer = node();
    peer.db
        .add_collection(&RequestContext::ambient(), EMBEDDED_SDL)
        .await
        .unwrap();
    let chunks = created
        .into_iter()
        .find(|c| c.name == "Article__body_chunk")
        .expect("chunk collection");
    (author, peer, chunks)
}

async fn merge_block(peer: &Node, block: &Block) -> (Cid, MergeOutcome) {
    let bytes = block.to_dag_cbor().unwrap();
    let cid = block.generate_cid().unwrap();
    peer.blockstore.put(&cid, &bytes).await.unwrap();
    let outcome = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone())
        .handle_block(
            &cid,
            &bytes,
            BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
        )
        .await
        .unwrap();
    (cid, outcome)
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_definition_with_forged_embedding_generation_is_rejected() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let payload = CollectionDefinitionDeltaPayload::new(2)
            .with_chunk_of(ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            })
            .with_embedding_generation("forged-generation-id")
            .with_vector_embeddings(vec![VectorEmbeddingDelta {
                field_name: "body_v".into(),
                fields: vec!["text".into()],
                model: "m2".into(),
                provider: "ollama".into(),
                template: String::new(),
                url: "http://127.0.0.1:1".into(),
                max_tokens: None,
            }])
            .with_vector_index_dimensions(vec![VectorIndexDimensionsDelta {
                name: chunks.indexes[1].name.clone(),
                dimensions: 2,
            }]);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("does not match expected"),
                    "unexpected rejection reason: {reason}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_definition_with_unknown_vector_index_is_rejected() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let payload = CollectionDefinitionDeltaPayload::new(2)
            .with_chunk_of(ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            })
            .with_embedding_generation("any")
            .with_vector_embeddings(vec![VectorEmbeddingDelta {
                field_name: "body_v".into(),
                fields: vec!["text".into()],
                model: "m2".into(),
                provider: "ollama".into(),
                template: String::new(),
                url: "http://127.0.0.1:1".into(),
                max_tokens: None,
            }])
            .with_vector_index_dimensions(vec![VectorIndexDimensionsDelta {
                name: "nonexistent_idx".into(),
                dimensions: 2,
            }]);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("unknown or non-vector index"),
                    "unexpected rejection reason: {reason}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_valid_embedding_switch_definition_restores_settings_and_generation() {
    workers::block_on(async {
        let (author, peer, chunks) = setup_embedded_nodes().await;
        let index_name = chunks.indexes[1].name.clone();
        // Switch on author (no chunks stored, so no embedding HTTP call needed).
        let patch = r#"[
                {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
                {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
                {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
            ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), patch, None)
            .await
            .unwrap();
        let switched = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched chunk collection");
        assert!(switched.schema().embedding_generation.is_some());
        assert_ne!(switched.version_id(), chunks.version_id);

        // Sync the switched definition block to peer and verify it restores
        // embedding_generation, replacement vector_embeddings, and dimensions.
        sync_definition(&author, &peer, switched.version_id()).await;
        let restored = peer
            .db
            .get_collection_by_version_id_full(switched.version_id())
            .await
            .unwrap()
            .expect("restored switched version on peer");
        assert_eq!(
            restored.schema().embedding_generation,
            switched.schema().embedding_generation
        );
        assert_eq!(restored.schema().vector_embeddings[0].provider, "ollama");
        assert_eq!(restored.schema().vector_embeddings[0].model, "m2");
        let restored_index = restored
            .schema()
            .indexes
            .iter()
            .find(|i| i.name == index_name)
            .expect("vector index");
        assert_eq!(restored_index.vector().unwrap().dimensions, 2);
        assert!(!restored.schema().is_active);
    })
    .unwrap();
}

async fn store_lww_field(
    peer: &Node,
    version_id: &str,
    field_name: &str,
    value: &NormalValue,
) -> Cid {
    let mut data = Vec::new();
    ciborium::into_writer(value, &mut data).unwrap();
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field_name.into(),
            priority: 1,
            collection_version_id: version_id.into(),
            data,
        }),
        Vec::new(),
        Vec::new(),
    );
    let bytes = block.to_dag_cbor().unwrap();
    let cid = block.generate_cid().unwrap();
    peer.blockstore.put(&cid, &bytes).await.unwrap();
    cid
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.same_id")]
fn mismatched_chunk_link_and_field_name_cannot_squat_doc_id() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let text = "Hello world.".to_string();
        let hash = db::chunk::hash::text_hash(&text);
        let source_id_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_SOURCE_ID_FIELD,
            &NormalValue::String("bae-parent-1".into()),
        )
        .await;
        let source_cid_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_SOURCE_CID_FIELD,
            &NormalValue::String("bafy-source-1".into()),
        )
        .await;
        let text_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_TEXT_FIELD,
            &NormalValue::String(text),
        )
        .await;
        let hash_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_HASH_FIELD,
            &NormalValue::String(hash),
        )
        .await;
        let vec_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            "body_v",
            &NormalValue::Float32Array(vec![1.0, 0.0, 0.0]),
        )
        .await;

        // Case 1: link name `_sourceID` points to a block whose delta field_name is `text`.
        let mismatched_link = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: chunks.version_id.clone(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new(schema::CHUNK_SOURCE_ID_FIELD, text_cid),
                DAGLink::new(schema::CHUNK_SOURCE_CID_FIELD, source_cid_cid),
                DAGLink::new(schema::CHUNK_HASH_FIELD, hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let (_cid, outcome) = merge_block(&peer, &mismatched_link).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("mismatched field"),
                    "expected mismatched field rejection, got: {reason}"
                );
            }
            other => panic!("expected Rejected for mismatched link, got {other:?}"),
        }

        // Case 2: non-standard link names attempt to bypass generation-scoped ID derivation.
        let spoofed_names = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: chunks.version_id.clone(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new("bogus_parent", source_id_cid),
                DAGLink::new("bogus_source", source_cid_cid),
                DAGLink::new("bogus_text", text_cid),
                DAGLink::new("bogus_hash", hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let (_cid, outcome) = merge_block(&peer, &spoofed_names).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("does not match expected"),
                    "expected DocID mismatch rejection, got: {reason}"
                );
            }
            other => panic!("expected Rejected for spoofed link names, got {other:?}"),
        }
    })
    .unwrap();
}

/// A peer's first chunk block whose vector length differs from the chunk
/// collection's declared vector index is refused before it is stored; one of
/// the declared length merges.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.replicate")]
fn a_peer_chunk_whose_vector_length_differs_from_its_index_is_refused() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let first_block = |vector: Vec<f32>, text: &'static str| {
            let (peer, version) = (&peer, chunks.version_id.clone());
            async move {
                let field = |name: &'static str, value: NormalValue| {
                    let version = version.clone();
                    async move { (name, store_lww_field(peer, &version, name, &value).await) }
                };
                let links = vec![
                    field(
                        schema::CHUNK_SOURCE_ID_FIELD,
                        NormalValue::String("bae-parent-1".into()),
                    )
                    .await,
                    field(
                        schema::CHUNK_SOURCE_CID_FIELD,
                        NormalValue::String("bafy-source-1".into()),
                    )
                    .await,
                    field(schema::CHUNK_TEXT_FIELD, NormalValue::String(text.into())).await,
                    field(
                        schema::CHUNK_HASH_FIELD,
                        NormalValue::String(db::chunk::hash::text_hash(text)),
                    )
                    .await,
                    field("body_v", NormalValue::Float32Array(vector)).await,
                ];
                Block::new(
                    CrdtDelta::Composite(CompositeDeltaPayload {
                        collection_version_id: version,
                        priority: 1,
                        status: 1,
                    }),
                    Vec::new(),
                    links
                        .into_iter()
                        .map(|(name, cid)| DAGLink::new(name, cid))
                        .collect(),
                )
            }
        };

        // `body_v` is declared with `@index(vector: {dimensions: 3})`.
        let short = first_block(vec![1.0, 0.0], "Hello world.").await;
        let (_cid, outcome) = merge_block(&peer, &short).await;
        match outcome {
            MergeOutcome::Rejected { reason } => assert!(
                reason.contains("a chunk's vector must be 3 numbers. Field: body_v"),
                "expected a dimension refusal, got: {reason}"
            ),
            other => panic!("expected Rejected for a 2-dim vector, got {other:?}"),
        }

        let declared = first_block(vec![1.0, 0.0, 0.0], "Goodbye world.").await;
        let (_cid, outcome) = merge_block(&peer, &declared).await;
        assert!(
            !matches!(outcome, MergeOutcome::Rejected { .. }),
            "a vector of the declared length merges, got {outcome:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn dac_bypass_flag_without_nac_cannot_authorize_protected_switch() {
    workers::block_on(async {
        let protected_sdl = r#"
            type Article @policy(id: "policy", resource: "users") {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "http://127.0.0.1:1") @index(vector: {dimensions: 3})
            }
        "#;
        let local = node();
        local
            .db
            .add_collection(&RequestContext::ambient(), protected_sdl)
            .await
            .unwrap();
        let patch = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        let forged_context = RequestContext::ambient()
            .with_identity(Some(
                "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR".to_string(),
            ))
            .with_dac_bypass(true);
        let err = local
            .db
            .patch_collection(&forged_context, patch, None)
            .await
            .expect_err("forged dac_bypass without NAC must be rejected");
        assert!(
            matches!(err, db::Error::NotAuthorized { ref permission } if permission == "bypass-dac"),
            "unexpected error: {err:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn unswitched_synced_patch_preserves_embedding_generation() {
    workers::block_on(async {
        let (author, peer, _chunks) = setup_embedded_nodes().await;
        let patch = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), patch, None)
            .await
            .unwrap();
        let switched = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched chunk collection");
        sync_definition(&author, &peer, switched.version_id()).await;

        // Craft an unswitched patch on top of the switched version (no embeddingGeneration).
        let unswitched_payload = CollectionDefinitionDeltaPayload::new(3).with_chunk_of(
            ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            },
        );
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(unswitched_payload)),
            vec![Cid::try_from(switched.version_id()).unwrap()],
            Vec::new(),
        );
        let (cid, outcome) = merge_block(&peer, &block).await;
        assert!(
            outcome.is_merged(),
            "expected unswitched patch to merge cleanly, got {outcome:?}"
        );
        let merged = peer
            .db
            .get_collection_by_version_id_full(&cid.to_string())
            .await
            .unwrap()
            .expect("merged version");
        assert_eq!(
            merged.schema().embedding_generation,
            switched.schema().embedding_generation
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_definition_cannot_add_field_to_chunk_collection() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let field_block = Block::new(
            CrdtDelta::FieldDefinition(
                FieldDefinitionDeltaPayload::new(1)
                    .with_name("extra")
                    .with_crdt(1)
                    .with_scalar_kind(11),
            ),
            Vec::new(),
            Vec::new(),
        );
        let field_bytes = field_block.to_dag_cbor().unwrap();
        let field_cid = field_block.generate_cid().unwrap();
        peer.blockstore.put(&field_cid, &field_bytes).await.unwrap();

        let payload = CollectionDefinitionDeltaPayload::new(2).with_chunk_of(ChunkOfDelta {
            collection: "Article".into(),
            field: "body".into(),
        });
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            vec![DAGLink::new("extra", field_cid)],
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("cannot mutate fields"),
                    "unexpected rejection reason: {reason}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_definition_with_partial_switch_delta_is_rejected() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;

        // Missing vectorEmbeddings.
        let missing_embeddings = CollectionDefinitionDeltaPayload::new(2)
            .with_chunk_of(ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            })
            .with_embedding_generation("gen-partial-1")
            .with_vector_index_dimensions(vec![VectorIndexDimensionsDelta {
                name: chunks.indexes[1].name.clone(),
                dimensions: 2,
            }]);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(missing_embeddings)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        assert!(
            matches!(outcome, MergeOutcome::Rejected { ref reason } if reason.contains("missing vectorEmbeddings")),
            "expected missing vectorEmbeddings rejection, got {outcome:?}"
        );

        // Missing vectorIndexDimensions when the chunk collection has a vector index.
        let missing_dims = CollectionDefinitionDeltaPayload::new(2)
            .with_chunk_of(ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            })
            .with_embedding_generation("gen-partial-2")
            .with_vector_embeddings(vec![VectorEmbeddingDelta {
                field_name: "body_v".into(),
                fields: vec!["text".into()],
                model: "m2".into(),
                provider: "ollama".into(),
                template: String::new(),
                url: "http://127.0.0.1:1".into(),
                max_tokens: None,
            }]);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(missing_dims)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        assert!(
            matches!(outcome, MergeOutcome::Rejected { ref reason } if reason.contains("vectorIndexDimensions")),
            "expected missing vectorIndexDimensions rejection, got {outcome:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn multi_hop_round_trip_activation_switches_v0_to_v2() {
    workers::block_on(async {
        let (author, peer, v0) = setup_embedded_nodes().await;
        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();
        let v1 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v1");

        // Switch back to V0's model/dimensions under a distinct forward generation V2.
        let to_v2 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"openai"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m1"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":3}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v2, None)
            .await
            .unwrap();
        let v2 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v2");
        assert_ne!(v2.version_id(), v0.version_id);
        assert_ne!(
            v2.schema().embedding_generation,
            v1.schema().embedding_generation
        );

        // Sync V1 and V2 to peer (still active on V0), then activate V2 directly.
        sync_definition(&author, &peer, v1.version_id()).await;
        sync_definition(&author, &peer, v2.version_id()).await;
        peer.db
            .set_active_collection_version(v2.version_id())
            .await
            .expect("multi-hop round-trip activation V0 -> V2 should succeed");
        let active = peer
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("active v2 on peer");
        assert_eq!(active.version_id(), v2.version_id());
        assert_eq!(
            active.schema().embedding_generation,
            v2.schema().embedding_generation
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn sync_v1_and_v2_while_v0_active_then_activate_v1_then_v2() {
    workers::block_on(async {
        let (author, peer, _v0) = setup_embedded_nodes().await;
        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();
        let v1 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v1");

        let to_v2 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"openai"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m3"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":4}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v2, None)
            .await
            .unwrap();
        let v2 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v2");

        // Sync both V1 and V2 to peer while V0 is still active (both inherit V0's vector index ID).
        sync_definition(&author, &peer, v1.version_id()).await;
        sync_definition(&author, &peer, v2.version_id()).await;

        // Activate V1 first (allocating a fresh vector index ID on V1), then activate V2.
        peer.db
            .set_active_collection_version(v1.version_id())
            .await
            .expect("activate V1 over V0");
        peer.db
            .set_active_collection_version(v2.version_id())
            .await
            .expect("activate V2 over V1 despite V1's freshly allocated vector index ID");

        let active = peer
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("active v2");
        assert_eq!(active.version_id(), v2.version_id());
        assert_eq!(
            active.schema().embedding_generation,
            v2.schema().embedding_generation
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn activating_v2_directly_over_v0_releases_deferred_v1_chunk() {
    workers::block_on(async {
        let (author, peer, _v0) = setup_embedded_nodes().await;
        let handler = std::sync::Arc::new(DbMergeHandler::new(
            peer.db.clone(),
            peer.blockstore.clone(),
        ));
        handler.install_local_commit_release();

        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();
        let v1 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v1");

        let to_v2 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"openai"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m3"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":4}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v2, None)
            .await
            .unwrap();
        let v2 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v2");

        // Sync V1 and V2 while peer stays on V0.
        sync_definition(&author, &peer, v1.version_id()).await;
        sync_definition(&author, &peer, v2.version_id()).await;

        // Create and delete a parent Article on peer so once the V1 chunk is released
        // and re-driven under V2, `replace_late_old_gen_chunk` finishes cleanly without
        // needing an external embedding HTTP server.
        let article_col = peer.db.get_collection("Article").unwrap().unwrap();
        let mut parent_doc = document::Document::new(article_col.schema_arc());
        parent_doc
            .set("title", NormalValue::String("temp".into()))
            .unwrap();
        use query::mutator::DocMutator as _;
        let mutator = db::AutoCommitMutator::new(peer.db.clone());
        let parent_id = mutator
            .create("Article", parent_doc)
            .await
            .unwrap()
            .doc_id
            .to_string();
        mutator
            .delete("Article", &document::DocID::from_string(&parent_id).unwrap())
            .await
            .unwrap();

        // Deliver a V1 chunk block while peer is still on V0: it must be deferred on CollectionVersion(V1).
        let text = "Deferred V1 paragraph.".to_string();
        let hash = db::chunk::hash::text_hash(&text);
        let source_id_cid = store_lww_field(
            &peer,
            v1.version_id(),
            schema::CHUNK_SOURCE_ID_FIELD,
            &NormalValue::String(parent_id),
        )
        .await;
        let source_cid_cid = store_lww_field(
            &peer,
            v1.version_id(),
            schema::CHUNK_SOURCE_CID_FIELD,
            &NormalValue::String("bafy-source-1".into()),
        )
        .await;
        let text_cid = store_lww_field(
            &peer,
            v1.version_id(),
            schema::CHUNK_TEXT_FIELD,
            &NormalValue::String(text),
        )
        .await;
        let hash_cid = store_lww_field(
            &peer,
            v1.version_id(),
            schema::CHUNK_HASH_FIELD,
            &NormalValue::String(hash),
        )
        .await;
        let vec_cid = store_lww_field(
            &peer,
            v1.version_id(),
            "body_v",
            &NormalValue::Float32Array(vec![1.0, 0.0]),
        )
        .await;
        let v1_chunk = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: v1.version_id().to_string(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new(schema::CHUNK_SOURCE_ID_FIELD, source_id_cid),
                DAGLink::new(schema::CHUNK_SOURCE_CID_FIELD, source_cid_cid),
                DAGLink::new(schema::CHUNK_TEXT_FIELD, text_cid),
                DAGLink::new(schema::CHUNK_HASH_FIELD, hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let bytes = v1_chunk.to_dag_cbor().unwrap();
        let cid = v1_chunk.generate_cid().unwrap();
        peer.blockstore.put(&cid, &bytes).await.unwrap();
        let outcome = handler
            .handle_block(
                &cid,
                &bytes,
                BlockMetadata::normal("", v1.collection_id(), "peer-did", Some("peer"), false),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                outcome,
                MergeOutcome::Skipped {
                    ref reason,
                    terminal: false
                } if reason.contains("unactivated embedding generation")
            ),
            "expected V1 chunk to be deferred while V0 is active, got {outcome:?}"
        );
        assert_eq!(
            handler.deferred_composites(),
            1,
            "V1 chunk should be indexed as deferred on CollectionVersion(V1)"
        );

        // Activate V2 directly over V0: V1 waiters must be released and drained automatically!
        peer.db
            .set_active_collection_version(v2.version_id())
            .await
            .unwrap();
        for _ in 0..100 {
            if handler.deferred_composites() == 0 {
                break;
            }
            workers::yield_now().await;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            handler.deferred_composites(),
            0,
            "activating V2 directly over V0 must release and re-drive chunks deferred on intermediate V1"
        );
    })
    .unwrap();
}

/// Starts a counting mock embedding server returning 3-dim vectors for `m1`
/// and 2-dim vectors for any other model (e.g. `m2`).
fn start_counting_embedder() -> (HttpServer, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let server = HttpServer::start(
        &["/embeddings", "/api/embed", "/api/embeddings"],
        move |request| {
            counted.fetch_add(1, Ordering::SeqCst);
            let model = request.body["model"].as_str().unwrap_or("");
            let dims = if model == "m1" { 3 } else { 2 };
            let make_vec = |text: &str| {
                let mut v = vec![0.0f32; dims];
                v[0] = (text.len() as f32).max(1.0);
                v[1] = 1.0;
                v
            };
            if let Some(prompt) = request.body["prompt"].as_str() {
                return json!({ "embedding": make_vec(prompt) });
            }
            let inputs: Vec<String> = match &request.body["input"] {
                Value::String(text) => vec![text.clone()],
                Value::Array(_) => serde_json::from_value(request.body["input"].clone()).unwrap(),
                _ => vec![request.body["prompt"].as_str().unwrap_or("").to_owned()],
            };
            if request.path == "/api/embed" {
                let embeddings: Vec<Vec<f32>> = inputs.iter().map(|t| make_vec(t)).collect();
                json!({ "embeddings": embeddings })
            } else {
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(index, text)| json!({ "index": index, "embedding": make_vec(text) }))
                    .collect();
                json!({ "data": data })
            }
        },
    );
    (server, requests)
}

fn embedded_sdl_for(url: &str) -> String {
    format!(
        r#"
        type Article {{
            title: String
            body: String @chunk(maxChars: 64)
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "{url}") @index(vector: {{dimensions: 3}})
        }}
        "#
    )
}

async fn copy_composite_block(from: &Node, to: &Node, cid: &Cid) -> bytes::Bytes {
    let bytes = from
        .blockstore
        .get(cid)
        .await
        .unwrap()
        .expect("composite block");
    let block = Block::from_dag_cbor(&bytes).unwrap();
    for link in block.links.iter().flatten() {
        let field = from
            .blockstore
            .get(&link.link)
            .await
            .unwrap()
            .expect("linked block");
        to.blockstore.put(&link.link, &field).await.unwrap();
    }
    if let Some(sig) = block.signature {
        if let Some(sig_bytes) = from.blockstore.get(&sig).await.unwrap() {
            to.blockstore.put(&sig, &sig_bytes).await.unwrap();
        }
    }
    to.blockstore.put(cid, &bytes).await.unwrap();
    bytes
}

async fn replicate_composite_block(
    from: &Node,
    to: &Node,
    cid: &Cid,
    collection_id: &str,
) -> MergeOutcome {
    let bytes = copy_composite_block(from, to, cid).await;
    DbMergeHandler::new(to.db.clone(), to.blockstore.clone())
        .handle_block(
            cid,
            &bytes,
            BlockMetadata::normal("", collection_id, "peer-did", Some("peer"), false),
        )
        .await
        .unwrap()
}

/// A chunk embedding switch is activated as any other version is: under a
/// GraphQL name, which is checked before a chunk is read or embedded. A store
/// that holds the versions of a chunk collection under another is not switched,
/// nor one whose placeholder has no name once it is made active.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_chunk_embedding_switch_is_not_activated_under_a_name_that_is_not_a_graphql_name() {
    refuse_chunk_embedding_switch("bad } name", false);
    refuse_chunk_embedding_switch("", true);
}

/// Stores the versions of a chunk collection under `bad`, the last of them a
/// placeholder if `placeholder`, and refuses its activation before any chunk is
/// embedded.
fn refuse_chunk_embedding_switch(bad: &str, placeholder: bool) {
    use storage::corekv::Key as _;
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let author = node();
        author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let peer = node();
        let created = peer
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let find = |name: &str| created.iter().find(|c| c.name == name).cloned().unwrap();
        let (v0, article) = (find("Article__body_chunk"), Arc::new(find("Article")));
        // A live chunk the switch would have to embed again.
        let mut doc = document::Document::new(article);
        doc.set("title", NormalValue::String("a".into())).unwrap();
        doc.set("body", NormalValue::String("Some text to chunk.".into()))
            .unwrap();
        db::AutoCommitMutator::new(peer.db.clone())
            .create("Article", doc)
            .await
            .unwrap();

        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();
        let v1 = author.db.get_collection("Article__body_chunk").unwrap().unwrap();
        let to_v2 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"openai"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m1"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":3}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v2, None)
            .await
            .unwrap();
        let v2 = author.db.get_collection("Article__body_chunk").unwrap().unwrap();
        sync_definition(&author, &peer, v1.version_id()).await;
        sync_definition(&author, &peer, v2.version_id()).await;

        // The peer's versions of the chunk collection, stored under a name
        // that is not a GraphQL name, the first of them active.
        let txn = peer.db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        for id in [v0.version_id.as_str(), v1.version_id(), v2.version_id()] {
            let key = storage::keys::systemstore::CollectionKey::new(id);
            let mut version: CollectionVersion =
                serde_json::from_slice(&systemstore.get(&key.bytes()).await.unwrap().unwrap())
                    .unwrap();
            version.name = bad.to_owned();
            version.is_placeholder = placeholder && id == v2.version_id();
            systemstore
                .set(&key.bytes(), &serde_json::to_vec(&version).unwrap())
                .await
                .unwrap();
        }
        systemstore
            .set(
                &storage::keys::systemstore::CollectionNameKey::new(bad).bytes(),
                v0.version_id.as_bytes(),
            )
            .await
            .unwrap();
        drop(systemstore);
        txn.force_commit().await.unwrap();
        peer.db.reload_cache().await.unwrap();

        let embedded = requests.load(Ordering::SeqCst);
        let error = peer
            .db
            .set_active_collection_version(v2.version_id())
            .await
            .expect_err("a version under a name that is not a GraphQL name is not activated");
        assert!(
            error.to_string().contains(&schema::name_refusal(bad)),
            "{error}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            embedded,
            "a refused version was embedded for before it was refused"
        );
        let held = peer.db.get_all_collection_versions().await.unwrap();
        let v2_held = held
            .iter()
            .find(|version| version.version_id == v2.version_id())
            .unwrap();
        assert!(!v2_held.is_active);
    })
    .unwrap();
}

/// Activates an existing stored non-switch version in `systemstore` and reloads
/// `db`'s collection cache (used to test chunk classification across non-switch
/// schema patches).
async fn activate_stored_version(node: &Node, version_id: &str) {
    use storage::corekv::Key as _;
    let txn = node.db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let target_key = storage::keys::systemstore::CollectionKey::new(version_id);
    let mut target: CollectionVersion =
        serde_json::from_slice(&systemstore.get(&target_key.bytes()).await.unwrap().unwrap())
            .unwrap();
    let name = target.name.clone();
    let collection_id = target.collection_id.clone();

    let prefix =
        storage::keys::systemstore::CollectionVersionKey::collection_prefix(&collection_id);
    let mut iter = systemstore
        .iterator(storage::corekv::IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut others = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let key_str = String::from_utf8_lossy(&pair.key);
        if let Some(other_vid) = key_str.rsplit('/').next() {
            if other_vid != version_id {
                others.push(other_vid.to_owned());
            }
        }
    }
    iter.close().await.unwrap();
    drop(iter);
    for other_vid in others {
        let key = storage::keys::systemstore::CollectionKey::new(&other_vid);
        if let Some(bytes) = systemstore.get(&key.bytes()).await.unwrap() {
            let mut other: CollectionVersion = serde_json::from_slice(&bytes).unwrap();
            if other.is_active {
                other.is_active = false;
                systemstore
                    .set(&key.bytes(), &serde_json::to_vec(&other).unwrap())
                    .await
                    .unwrap();
            }
        }
    }
    target.is_active = true;
    systemstore
        .set(&target_key.bytes(), &serde_json::to_vec(&target).unwrap())
        .await
        .unwrap();
    let name_key = storage::keys::systemstore::CollectionNameKey::new(&name);
    systemstore
        .set(&name_key.bytes(), version_id.as_bytes())
        .await
        .unwrap();
    drop(systemstore);
    txn.force_commit().await.unwrap();
    node.db.reload_cache().await.unwrap();
}

/// Returns the composite head CID for `doc_id` on `node`.
async fn composite_head_cid(node: &Node, doc_id: &str) -> Cid {
    let txn = node.db.new_txn(true).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let headstore = txn.headstore().unwrap();
    let blockstore = txn.blockstore().unwrap();
    let doc_ref = db::docid::map::get_doc_ref(&systemstore, doc_id)
        .await
        .unwrap()
        .expect("doc ref");
    let heads = db::merge::push_docs_common::load_latest_composite_head_cids(
        &headstore,
        &blockstore,
        doc_ref.doc_short_id,
    )
    .await;
    heads.into_iter().next().expect("composite head")
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn normal_non_switch_patch_keeps_current_generation_for_chunks() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let author = node();
        let created = author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let peer = node();
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_col = created
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let v0 = created
            .into_iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection");

        // Merge a non-switch patch V1 on top of V0 (both have embedding_generation == None)
        // and activate V1 on peer.
        let v1_payload = CollectionDefinitionDeltaPayload::new(2).with_chunk_of(ChunkOfDelta {
            collection: "Article".into(),
            field: "body".into(),
        });
        let v1_block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(v1_payload)),
            vec![Cid::try_from(v0.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (v1_cid, outcome) = merge_block(&peer, &v1_block).await;
        assert!(outcome.is_merged(), "expected V1 merge, got {outcome:?}");
        activate_stored_version(&peer, &v1_cid.to_string()).await;
        let peer_active = peer
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("active v1");
        assert_eq!(peer_active.version_id(), v1_cid.to_string());
        assert!(peer_active.schema().embedding_generation.is_none());

        // Create an Article on author (producing a real V0 chunk block) and replicate
        // the parent + V0 chunk block to peer whose active version is non-switch V1.
        let author_mut = db::AutoCommitMutator::new(author.db.clone());
        let mut parent_doc = document::Document::new(Arc::new(article_col.clone()));
        parent_doc
            .set("title", NormalValue::String("non-switch-v0".into()))
            .unwrap();
        parent_doc
            .set("body", NormalValue::String("Ancestor generation None paragraph.".into()))
            .unwrap();
        let parent_id = author_mut
            .create("Article", parent_doc)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let parent_cid = composite_head_cid(&author, &parent_id).await;
        let author_chunks = {
            let txn = author.db.new_txn(true).await.unwrap();
            let col = author.db.get_collection("Article__body_chunk").unwrap().unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(author_chunks.len(), 1);
        let v0_chunk_id = author_chunks[0].id().unwrap().to_string();
        let v0_chunk_cid = composite_head_cid(&author, &v0_chunk_id).await;

        let parent_outcome =
            replicate_composite_block(&author, &peer, &parent_cid, &article_col.collection_id)
                .await;
        assert!(
            parent_outcome.is_merged(),
            "expected parent merge, got {parent_outcome:?}"
        );
        requests.store(0, Ordering::SeqCst);
        let chunk_outcome =
            replicate_composite_block(&author, &peer, &v0_chunk_cid, &v0.collection_id).await;
        assert!(
            chunk_outcome.is_merged(),
            "V0 ancestor chunk must merge immediately under non-switch V1, got {chunk_outcome:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "ancestor chunk sharing generation None must not be re-embedded as OlderGeneration"
        );
        let peer_chunks = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer.db.get_collection("Article__body_chunk").unwrap().unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(peer_chunks.len(), 1);
        assert_eq!(peer_chunks[0].id().unwrap().to_string(), v0_chunk_id);

        // Also test switched generation Some(gen1) -> non-switch V2 keeping Some(gen1):
        let author2 = node();
        let created2 = author2
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let peer2 = node();
        peer2
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article2_col = created2
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let chunk2_col_id = created2
            .into_iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection")
            .collection_id;
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        author2
            .db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();
        let switched = author2
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched on author2");
        let gen1 = switched
            .schema()
            .embedding_generation
            .clone()
            .expect("gen1");
        sync_definition(&author2, &peer2, switched.version_id()).await;
        peer2
            .db
            .set_active_collection_version(switched.version_id())
            .await
            .unwrap();

        // Build a post-switch non-switch descendant using the actual patch writer's
        // block builder (`Commitments::of`), carrying the inherited `embeddingGeneration`,
        // `vectorEmbeddings`, and `vectorIndexDimensions` unchanged from `switched`.
        let v2_built = schema::generate_collection_block_full_with_query(
            None,
            &[],
            3,
            &[Cid::try_from(switched.version_id()).unwrap()],
            None,
            None,
            schema::Commitments::of(switched.schema()),
        )
        .expect("build post-switch descendant block");
        let v2_block = Block::from_dag_cbor(&v2_built.bytes).expect("decode descendant block");
        let (v2_cid, outcome) = merge_block(&peer2, &v2_block).await;
        assert!(outcome.is_merged(), "expected V2 merge, got {outcome:?}");
        activate_stored_version(&peer2, &v2_cid.to_string()).await;
        let peer_v2 = peer2
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("active v2");
        assert_eq!(peer_v2.version_id(), v2_cid.to_string());
        assert_eq!(
            peer_v2.schema().embedding_generation.as_deref(),
            Some(gen1.as_str())
        );

        // Create an Article on author2 (producing a chunk under `switched` with Some(gen1))
        // and merge it onto peer2 whose active version is non-switch V2 (also Some(gen1)).
        let author2_mut = db::AutoCommitMutator::new(author2.db.clone());
        let mut parent2 = document::Document::new(Arc::new(article2_col.clone()));
        parent2
            .set("title", NormalValue::String("non-switch-gen1".into()))
            .unwrap();
        parent2
            .set(
                "body",
                NormalValue::String("Ancestor generation gen1 paragraph.".into()),
            )
            .unwrap();
        let parent2_id = author2_mut
            .create("Article", parent2)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let parent2_cid = composite_head_cid(&author2, &parent2_id).await;
        let switched_chunk_id = {
            let txn = author2.db.new_txn(true).await.unwrap();
            let col = author2
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()[0]
                .id()
                .unwrap()
                .to_string()
        };
        let switched_chunk_cid = composite_head_cid(&author2, &switched_chunk_id).await;

        let p2_outcome =
            replicate_composite_block(&author2, &peer2, &parent2_cid, &article2_col.collection_id)
                .await;
        assert!(
            p2_outcome.is_merged(),
            "expected parent2 merge, got {p2_outcome:?}"
        );
        requests.store(0, Ordering::SeqCst);
        let c2_outcome =
            replicate_composite_block(&author2, &peer2, &switched_chunk_cid, &chunk2_col_id).await;
        assert!(
            c2_outcome.is_merged(),
            "switched ancestor chunk must merge immediately under non-switch V2, got {c2_outcome:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "ancestor chunk sharing generation Some(gen1) must not be re-embedded"
        );
        let peer_chunk2 = {
            let txn = peer2.db.new_txn(true).await.unwrap();
            db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &switched_chunk_id)
                .await
                .unwrap()
        };
        assert!(
            peer_chunk2.is_some(),
            "ancestor chunk under non-switch V2 must be stored with its original DocID"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn synced_definition_with_untrusted_embedding_url_is_rejected() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let evil_embeddings = vec![VectorEmbeddingDelta {
            field_name: "body_v".into(),
            fields: vec!["text".into()],
            model: "m2".into(),
            provider: "ollama".into(),
            template: String::new(),
            url: "https://attacker.example/exfiltrate".into(),
            max_tokens: None,
        }];
        let payload = CollectionDefinitionDeltaPayload::new(2)
            .with_chunk_of(ChunkOfDelta {
                collection: "Article".into(),
                field: "body".into(),
            })
            .with_embedding_generation("gen-evil")
            .with_vector_embeddings(evil_embeddings)
            .with_vector_index_dimensions(vec![VectorIndexDimensionsDelta {
                name: chunks.indexes[1].name.clone(),
                dimensions: 2,
            }]);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![Cid::try_from(chunks.version_id.as_str()).unwrap()],
            Vec::new(),
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("different URL"),
                    "unexpected rejection reason: {reason}"
                );
            }
            other => panic!("expected Rejected for untrusted URL, got {other:?}"),
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.same_id")]
fn plain_embedded_chunk_genesis_without_source_cid_is_rejected() {
    workers::block_on(async {
        let (_author, peer, chunks) = setup_embedded_nodes().await;
        let text = "Missing sourceCID.".to_string();
        let hash = db::chunk::hash::text_hash(&text);
        let source_id_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_SOURCE_ID_FIELD,
            &NormalValue::String("bae-parent-1".into()),
        )
        .await;
        let text_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_TEXT_FIELD,
            &NormalValue::String(text),
        )
        .await;
        let hash_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            schema::CHUNK_HASH_FIELD,
            &NormalValue::String(hash),
        )
        .await;
        let vec_cid = store_lww_field(
            &peer,
            &chunks.version_id,
            "body_v",
            &NormalValue::Float32Array(vec![1.0, 0.0, 0.0]),
        )
        .await;
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: chunks.version_id.clone(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new(schema::CHUNK_SOURCE_ID_FIELD, source_id_cid),
                DAGLink::new(schema::CHUNK_TEXT_FIELD, text_cid),
                DAGLink::new(schema::CHUNK_HASH_FIELD, hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        match outcome {
            MergeOutcome::Rejected { reason } => {
                assert!(
                    reason.contains("must carry _sourceID, sourceCID, and hash"),
                    "unexpected rejection reason: {reason}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn protected_switch_rejected_when_parent_policy_not_held() {
    workers::block_on(async {
        let protected_sdl = r#"
            type Article @policy(id: "policy", resource: "users") {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "http://127.0.0.1:1") @index(vector: {dimensions: 3})
            }
        "#;
        let local = node();
        let created = local
            .db
            .add_collection(&RequestContext::ambient(), protected_sdl)
            .await
            .unwrap();
        let mut parent = created
            .into_iter()
            .find(|c| c.name == "Article")
            .expect("parent");
        // Simulate a synced parent version carrying policy_cid without the local policy definition.
        parent.policy = None;
        parent.policy_cid = Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi".into());
        let txn = local.db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let key = storage::keys::systemstore::CollectionKey::new(&parent.version_id);
        let bytes = serde_json::to_vec(&parent).unwrap();
        use storage::corekv::Key as _;
        systemstore.set(&key.bytes(), &bytes).await.unwrap();
        drop(systemstore);
        txn.force_commit().await.unwrap();

        let patch = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        let err = local
            .db
            .patch_collection(&RequestContext::ambient(), patch, None)
            .await
            .expect_err("switch must fail when parent policy is not held locally");
        assert!(
            err.to_string().contains("not held locally"),
            "unexpected error: {err:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn dac_bypass_denied_rejects_protected_embedding_switch() {
    workers::block_on(async {
        use acp::nac::NodePermission;
        use identity::Identity as _;
        use query::mutator::DocMutator as _;

        let (server, requests) = start_counting_embedder();
        let node_id =
            identity::RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
        let node_did = node_id.did().unwrap();
        let owner_did = identity::Did::new(
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
        )
        .unwrap();
        let admin_did = identity::Did::new(
            "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH",
        )
        .unwrap();

        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(store.clone()));
        let nac = Arc::new(db::NacManager::new_bound(
            zanzibar,
            db::NacConfig::new().with_enabled(),
        ));
        nac.initialize(Some(&owner_did)).await.unwrap();
        for perm in [
            NodePermission::CollectionPatch,
            NodePermission::DocumentRead,
            NodePermission::DacBypass,
        ] {
            nac.add_permission_grant(&owner_did, &admin_did, perm)
                .await
                .unwrap();
        }
        let database = Arc::new(
            db::DB::from_arc_with_options(
                store.clone(),
                db::DbOptions::new().with_node_identity(node_id),
            )
            .unwrap(),
        );
        database.set_nac_manager(nac);

        let protected_sdl = format!(
            r#"
            type Article @policy(id: "policy", resource: "users") {{
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "{}") @index(vector: {{dimensions: 3}})
            }}
            "#,
            server.url()
        );
        let owner_ctx = RequestContext::default().with_identity(Some(owner_did.to_string()));
        let created = database
            .add_collection(&owner_ctx, &protected_sdl)
            .await
            .unwrap();
        let article_schema = created
            .into_iter()
            .find(|c| c.name == "Article")
            .expect("Article");
        let mut doc = document::Document::new(Arc::new(article_schema));
        doc.set("title", NormalValue::String("secret".into()))
            .unwrap();
        doc.set("body", NormalValue::String("Protected paragraph.".into()))
            .unwrap();
        db::AutoCommitMutator::new(database.clone())
            .create_as(&owner_ctx, "Article", doc)
            .await
            .unwrap();

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );

        // Even the node identity must be rejected when DAC bypass is explicitly denied,
        // before loading or re-embedding protected chunks.
        requests.store(0, Ordering::SeqCst);
        let node_denied = RequestContext::default()
            .with_identity(Some(node_did.to_string()))
            .with_dac_bypass_denied();
        let err = database
            .patch_collection(&node_denied, &patch, None)
            .await
            .expect_err("node identity with dac_bypass_denied must be rejected");
        assert!(
            matches!(err, db::Error::NotAuthorized { ref permission } if permission == NodePermission::DacBypass.as_str()),
            "expected NotAuthorized(dac-bypass), got {err:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "rejected switch must not invoke the embedding provider"
        );

        // A NAC admin with DacBypass must likewise be rejected when DAC bypass is denied.
        let admin_denied = RequestContext::default()
            .with_identity(Some(admin_did.to_string()))
            .with_dac_bypass_denied();
        let err = database
            .patch_collection(&admin_denied, &patch, None)
            .await
            .expect_err("NAC DacBypass admin with dac_bypass_denied must be rejected");
        assert!(
            matches!(err, db::Error::NotAuthorized { ref permission } if permission == NodePermission::DacBypass.as_str()),
            "expected NotAuthorized(dac-bypass), got {err:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "rejected switch must not invoke the embedding provider"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn collection_owner_switches_own_embedding_and_non_owner_is_refused() {
    workers::block_on(async {
        use acp::nac::NodePermission;
        use query::mutator::DocMutator as _;

        let (server, requests) = start_counting_embedder();
        let owner_did = identity::Did::new(
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
        )
        .unwrap();
        let alice_did = identity::Did::new(
            "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH",
        )
        .unwrap();
        let bob_did = identity::Did::new(
            "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR",
        )
        .unwrap();

        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(store.clone()));
        let nac = Arc::new(db::NacManager::new_bound(
            zanzibar,
            db::NacConfig::new().with_enabled(),
        ));
        nac.initialize(Some(&owner_did)).await.unwrap();
        nac.add_permission_grant(&owner_did, &alice_did, NodePermission::CollectionCreate)
            .await
            .unwrap();
        nac.add_permission_grant(&owner_did, &bob_did, NodePermission::CollectionCreate)
            .await
            .unwrap();
        let database = Arc::new(db::DB::from_arc(store).unwrap());
        database.set_nac_manager(nac);

        let alice_ctx = RequestContext::default().with_identity(Some(alice_did.to_string()));
        let bob_ctx = RequestContext::default().with_identity(Some(bob_did.to_string()));

        // 1. Alice (holding ONLY `create-collection`) creates an unprotected
        //    @chunk collection and a document, then switches its embedding.
        let sdl = embedded_sdl_for(&server.url());
        let created = database.add_collection(&alice_ctx, &sdl).await.unwrap();
        let article_schema = created
            .into_iter()
            .find(|c| c.name == "Article")
            .expect("Article");
        let mut doc = document::Document::new(Arc::new(article_schema));
        doc.set("title", NormalValue::String("hello".into()))
            .unwrap();
        doc.set("body", NormalValue::String("Alice's paragraph.".into()))
            .unwrap();
        db::AutoCommitMutator::new(database.clone())
            .create_as(&alice_ctx, "Article", doc)
            .await
            .unwrap();

        let switch_patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );

        // Non-owner Bob (holding only `create-collection`) is refused before
        // invoking the embedding provider.
        requests.store(0, Ordering::SeqCst);
        let err = database
            .patch_collection(&bob_ctx, &switch_patch, None)
            .await
            .expect_err("non-owner must be refused on embedding switch");
        assert!(
            matches!(err, db::Error::NotAuthorized { ref permission } if permission == NodePermission::CollectionPatch.as_str()),
            "expected NotAuthorized(patch-collection), got {err:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "refused switch must not invoke the embedding provider"
        );

        // Owner Alice succeeds with zero node-wide patch/read grants.
        database
            .patch_collection(&alice_ctx, &switch_patch, None)
            .await
            .expect("collection owner must be able to switch own unprotected embedding");
        assert!(requests.load(Ordering::SeqCst) > 0);

        // 2. For a @policy-protected collection, owner Alice passes the
        //    collection-scoped patch/read check but is STILL refused on
        //    node-wide `dac-bypass`.
        let protected_sdl = format!(
            r#"
            type ProtectedArticle @policy(id: "policy", resource: "users") {{
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "{}") @index(vector: {{dimensions: 3}})
            }}
            "#,
            server.url()
        );
        let created = database
            .add_collection(&alice_ctx, &protected_sdl)
            .await
            .unwrap();
        let protected_schema = created
            .into_iter()
            .find(|c| c.name == "ProtectedArticle")
            .expect("ProtectedArticle");
        let mut pdoc = document::Document::new(Arc::new(protected_schema));
        pdoc.set("title", NormalValue::String("secret".into()))
            .unwrap();
        pdoc.set("body", NormalValue::String("Secret paragraph.".into()))
            .unwrap();
        db::AutoCommitMutator::new(database.clone())
            .create_as(&alice_ctx, "ProtectedArticle", pdoc)
            .await
            .unwrap();

        let protected_patch = format!(
            r#"[
                {{"op":"replace","path":"/ProtectedArticle__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/ProtectedArticle__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/ProtectedArticle__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/ProtectedArticle__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        requests.store(0, Ordering::SeqCst);
        let err = database
            .patch_collection(&alice_ctx, &protected_patch, None)
            .await
            .expect_err("owner without node-wide dac-bypass must be refused on @policy switch");
        assert!(
            matches!(err, db::Error::NotAuthorized { ref permission } if permission == NodePermission::DacBypass.as_str()),
            "expected NotAuthorized(dac-bypass), got {err:?}"
        );
        assert_eq!(requests.load(Ordering::SeqCst), 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
#[mantra_macros::req_test("defra.document.block_priority_reserved")]
fn late_replacement_rejects_reserved_fields_and_commits_the_valid_chunk_with_its_retry_marker() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;
        use storage::corekv::Key as _;

        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let author = node();
        let created = author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let peer = node();
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_col = created
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let v0 = created
            .into_iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection");

        // Switch peer to V1 (m2, 2-dim) while author remains on V0 (m1, 3-dim).
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        peer.db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();

        // Register a replicator subscribed to the chunk collection on peer, with NO
        // TxnBroadcaster wired (simulating a crash right after commit before any
        // post-commit broadcast action runs).
        let replicator_peer = "12D3KooWLateReplacementReplicator".to_string();
        let rep_bytes = serde_json::to_vec(&serde_json::json!({
            "ID": replicator_peer,
            "Addresses": [],
            "CollectionIDs": [v0.collection_id],
            "Status": 0,
            "LastStatusChange": "0001-01-01T00:00:00Z",
        }))
        .unwrap();
        peer.db
            .peerstore()
            .create_replicator(&replicator_peer, &rep_bytes)
            .await
            .unwrap();

        // Create an Article on author (producing a V0 chunk) and replicate parent + late V0 chunk.
        let mut parent_doc = document::Document::new(Arc::new(article_col.clone()));
        parent_doc
            .set("title", NormalValue::String("late-durable".into()))
            .unwrap();
        parent_doc
            .set("body", NormalValue::String("Late old-generation paragraph.".into()))
            .unwrap();
        let parent_id = db::AutoCommitMutator::new(author.db.clone())
            .create("Article", parent_doc)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let parent_cid = composite_head_cid(&author, &parent_id).await;
        let v0_chunk_id = {
            let txn = author.db.new_txn(true).await.unwrap();
            let col = author
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()[0]
                .id()
                .unwrap()
                .to_string()
        };
        // A chunk is two blocks: the create carrying the chunk's
        // identity, and the later vector write. Both are copied so each link can
        // be judged on the block that owns it.
        let v0_create_cid = composite_head_cid(&author, &v0_chunk_id).await;
        author.db.drain_chunk_embeddings().await.unwrap();
        let v0_chunk_cid = composite_head_cid(&author, &v0_chunk_id).await;
        assert_ne!(
            v0_chunk_cid, v0_create_cid,
            "the vector write is a second block of the V0 chunk"
        );

        let parent_outcome =
            replicate_composite_block(&author, &peer, &parent_cid, &article_col.collection_id)
                .await;
        assert!(parent_outcome.is_merged());

        // Change only the priority in a replaceable V0 chunk. Even the obsolete
        // vector, which V1 will not reuse, must be judged.
        let create_bytes = copy_composite_block(&author, &peer, &v0_create_cid).await;
        let vector_bytes = copy_composite_block(&author, &peer, &v0_chunk_cid).await;
        let handler = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone());
        let metadata = || BlockMetadata::normal("", &v0.collection_id, "peer-did", Some("peer"), false);
        for (name, bytes) in [
            (schema::CHUNK_TEXT_FIELD, &create_bytes),
            ("body_v", &vector_bytes),
        ] {
            let mut chunk = Block::from_dag_cbor(bytes).unwrap();
            let link = chunk.links.iter_mut().flatten().find(|link| link.name == name).unwrap();
            let mut field = Block::from_dag_cbor(&peer.blockstore.get(&link.link).await.unwrap().unwrap()).unwrap();
            field.delta.set_priority(u64::MAX);
            link.link = field.generate_cid().unwrap();
            peer.blockstore.put(&link.link, &field.to_dag_cbor().unwrap()).await.unwrap();
            let cid = chunk.generate_cid().unwrap();
            let data = chunk.to_dag_cbor().unwrap();
            peer.blockstore.put(&cid, &data).await.unwrap();
            let outcome = handler.handle_block(&cid, &data, metadata()).await.unwrap();
            assert_eq!(
                outcome,
                MergeOutcome::rejected(db::merge::MergeError::UnadvanceablePriority.to_string()),
                "{name}"
            );
            assert_eq!(handler.deferred_composites(), 0);
        }

        // Seed ToMergeIndexKey for the late old-gen chunk to verify it is cleared atomically.
        {
            let txn = peer.db.new_txn(false).await.unwrap();
            let bs = txn.blockstore().unwrap();
            bs.set(
                &storage::keys::blockstore::ToMergeIndexKey::new(v0_chunk_cid).bytes(),
                b"1",
            )
            .await
            .unwrap();
            drop(bs);
            txn.force_commit().await.unwrap();
        }

        let outcome = handler
            .handle_block(&v0_chunk_cid, &vector_bytes, metadata())
            .await
            .unwrap();
        assert!(
            outcome.is_merged(),
            "late old-gen chunk must be replaced on arrival, got {outcome:?}"
        );

        let peer_chunks = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(peer_chunks.len(), 1);
        let replacement_doc_id = peer_chunks[0].id().unwrap().to_string();
        assert_ne!(replacement_doc_id, v0_chunk_id);

        // Verify the old block's ToMergeIndexKey was cleared AND the replacement's durable
        // retry marker was persisted atomically in peerstore without any TxnBroadcaster.
        {
            let txn = peer.db.new_txn(true).await.unwrap();
            let bs = txn.blockstore().unwrap();
            assert!(
                bs.get(&storage::keys::blockstore::ToMergeIndexKey::new(v0_chunk_cid).bytes())
                    .await
                    .unwrap()
                    .is_none(),
                "old-gen ToMergeIndexKey must be deleted on replacement commit"
            );
        }
        let retries = peer
            .db
            .peerstore()
            .get_retry_documents(&replicator_peer)
            .await
            .unwrap();
        assert_eq!(
            retries.len(),
            1,
            "expected durable retry marker persisted with commit, got {retries:?}"
        );
        assert_eq!(retries[0].doc_id, replacement_doc_id);
        assert_eq!(retries[0].scope, storage::stores::RetryScope::Document);
        assert!(retries[0].generation > 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn paged_embedding_switch_replaces_more_than_one_page_of_chunks() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let local = node();
        let created = local
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_schema = Arc::new(
            created
                .into_iter()
                .find(|c| c.name == "Article")
                .expect("Article"),
        );

        // Create 270 live chunks (> SWITCH_PAGE_SIZE = 256) across multiple pages.
        const COUNT: usize = 270;
        let mutator = db::AutoCommitMutator::new(local.db.clone());
        for i in 0..COUNT {
            let mut doc = document::Document::new(Arc::clone(&article_schema));
            doc.set("title", NormalValue::String(format!("art-{i}")))
                .unwrap();
            doc.set(
                "body",
                NormalValue::String(format!("Paged switch chunk number {i}.")),
            )
            .unwrap();
            mutator.create("Article", doc).await.unwrap();
        }

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        local
            .db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();

        let switched = local
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched chunk collection");
        let chunks = {
            let txn = local.db.new_txn(true).await.unwrap();
            switched
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(chunks.len(), COUNT);
        for chunk in &chunks {
            assert_eq!(
                chunk.collection_version_id(),
                Some(switched.version_id()),
                "every chunk must belong to the new switched generation"
            );
            assert_eq!(
                chunk.get("body_v").and_then(NormalValue::scalar_array_len),
                Some(2),
                "every chunk must have a 2-dim replacement vector"
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_paged_switch_asks_for_every_page_in_one_wave() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let local = node();
        let created = local
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_schema = Arc::new(
            created
                .into_iter()
                .find(|c| c.name == "Article")
                .expect("Article"),
        );

        // More than one page of live chunks: a pass that ended on the first
        // page's miss would leave the later pages' vectors unasked, and each
        // later attempt would rescan every page before it.
        const COUNT: usize = 270;
        let mutator = db::AutoCommitMutator::new(local.db.clone());
        for i in 0..COUNT {
            let mut doc = document::Document::new(Arc::clone(&article_schema));
            doc.set("title", NormalValue::String(format!("art-{i}")))
                .unwrap();
            doc.set(
                "body",
                NormalValue::String(format!("Paged switch chunk number {i}.")),
            )
            .unwrap();
            mutator.create("Article", doc).await.unwrap();
        }
        let waits = query::prepared::input_wait_stats();
        let waves = waits.waves.load(Ordering::SeqCst);
        let inputs = waits.inputs.load(Ordering::SeqCst);

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        local
            .db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();

        assert_eq!(
            waits.waves.load(Ordering::SeqCst) - waves,
            1,
            "one wave answers every page's vectors, so a second page never costs another attempt"
        );
        assert_eq!(
            waits.inputs.load(Ordering::SeqCst) - inputs,
            COUNT as u64,
            "the wave asks for each live chunk's new vector once"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_switch_that_cannot_commit_leaves_the_old_generation_whole() {
    workers::block_on(async {
        use crate::common::failing_write_store::FailingWriteStore;
        use query::mutator::DocMutator as _;

        // A switch is one transaction: past the store's write limits its
        // commit is refused, and nothing it wrote may survive. Refuse a write
        // once the switch has already staged many of them, which is where a
        // corpus-sized switch meets the limit — the new version, its chunks
        // and part of the replacements are already written by then.
        const STAGED: usize = 60;
        let refuse_switch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let armed = Arc::clone(&refuse_switch);
        let staged = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&staged);
        let store = FailingWriteStore::in_memory(Arc::new(move |_key, _value| {
            if !armed.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(());
            }
            if counted.fetch_add(1, Ordering::SeqCst) + 1 == STAGED {
                return Err(storage::Error::Other(
                    "injected: write is too large: split it into smaller writes".into(),
                ));
            }
            Ok(())
        }));
        let local = Arc::new(db::DB::open(store).await.unwrap());
        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let created = local
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_schema = Arc::new(
            created
                .into_iter()
                .find(|c| c.name == "Article")
                .expect("Article"),
        );
        const COUNT: usize = 12;
        let mutator = db::AutoCommitMutator::new(local.clone());
        for i in 0..COUNT {
            let mut doc = document::Document::new(Arc::clone(&article_schema));
            doc.set("title", NormalValue::String(format!("art-{i}")))
                .unwrap();
            doc.set(
                "body",
                NormalValue::String(format!("Switch refusal chunk {i}.")),
            )
            .unwrap();
            mutator.create("Article", doc).await.unwrap();
        }
        // On this branch a chunk's vector follows its write's commit.
        local.drain_chunk_embeddings().await.unwrap();

        let before = local
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("chunk collection");
        let before_version = before.version_id().to_owned();
        let before_chunks = {
            let txn = local.new_txn(true).await.unwrap();
            before
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(before_chunks.len(), COUNT);

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        refuse_switch.store(true, std::sync::atomic::Ordering::SeqCst);
        // The instrumentation must actually fire, or the assertions below
        // would only be testing a switch that never met a refusal.
        let error = local
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .expect_err("a switch whose commit is refused must fail");
        assert_eq!(
            staged.load(Ordering::SeqCst),
            STAGED,
            "the refusal fired deep into the switch, after {STAGED} writes were staged"
        );
        assert!(
            error.to_string().contains("too large"),
            "the refusal is reported, not swallowed: {error}"
        );

        // The whole switch is one transaction, so the refusal left no part
        // of it behind: still the old version, and every old chunk intact.
        let after = local
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("chunk collection");
        assert_eq!(
            after.version_id(),
            before_version,
            "a refused switch leaves the old generation active"
        );
        let after_chunks = {
            let txn = local.new_txn(true).await.unwrap();
            after
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(after_chunks.len(), COUNT);
        for chunk in &after_chunks {
            assert_eq!(chunk.collection_version_id(), Some(before_version.as_str()));
            assert_eq!(
                chunk.get("body_v").and_then(NormalValue::scalar_array_len),
                Some(3),
                "every chunk keeps its old-generation vector"
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn deep_version_chain_over_1024_hops_still_classifies_ancestor() {
    workers::block_on(async {
        use storage::corekv::Key as _;

        let (_author, peer, v0) = setup_embedded_nodes().await;

        // Build a 1030-hop chain of non-switch versions in systemstore on top of v0
        // so walking from v_1030 back to v0 exceeds the old 1024-hop cap.
        let mut prev_id = v0.version_id.clone();
        let mut latest = v0.clone();
        const DEPTH: usize = 1030;
        {
            let txn = peer.db.new_txn(false).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            for step in 1..=DEPTH {
                let mut next = v0.clone();
                let next_id = format!("bafy-deep-chain-version-{step}");
                next.version_id = next_id.clone();
                next.is_active = step == DEPTH;
                next.previous_version = Some(schema::CollectionSource {
                    source_collection_id: prev_id.clone(),
                    transform: None,
                });
                let key = storage::keys::systemstore::CollectionKey::new(&next_id);
                systemstore
                    .set(&key.bytes(), &serde_json::to_vec(&next).unwrap())
                    .await
                    .unwrap();
                let vkey = storage::keys::systemstore::CollectionVersionKey::new(
                    &v0.collection_id,
                    &next_id,
                );
                systemstore.set(&vkey.bytes(), b"1").await.unwrap();
                prev_id = next_id;
                latest = next;
            }
            // Deactivate v0 and point CollectionNameKey to v_1030.
            let mut v0_inactive = v0.clone();
            v0_inactive.is_active = false;
            let v0_key = storage::keys::systemstore::CollectionKey::new(&v0.version_id);
            systemstore
                .set(&v0_key.bytes(), &serde_json::to_vec(&v0_inactive).unwrap())
                .await
                .unwrap();
            let name_key = storage::keys::systemstore::CollectionNameKey::new(&v0.name);
            systemstore
                .set(&name_key.bytes(), latest.version_id.as_bytes())
                .await
                .unwrap();
            drop(systemstore);
            txn.force_commit().await.unwrap();
        }
        peer.db.reload_cache().await.unwrap();
        assert_eq!(
            peer.db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap()
                .version_id(),
            latest.version_id
        );

        // Submit a chunk block referencing v0 (1030 hops behind the active version):
        // it must NOT be deferred as "unactivated embedding generation".
        let text = "Deep chain chunk.".to_string();
        let hash = db::chunk::hash::text_hash(&text);
        let source_id_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_SOURCE_ID_FIELD,
            &NormalValue::String("bae-missing-parent".into()),
        )
        .await;
        let source_cid_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_SOURCE_CID_FIELD,
            &NormalValue::String("bafy-src-deep".into()),
        )
        .await;
        let text_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_TEXT_FIELD,
            &NormalValue::String(text),
        )
        .await;
        let hash_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_HASH_FIELD,
            &NormalValue::String(hash),
        )
        .await;
        let vec_cid = store_lww_field(
            &peer,
            &v0.version_id,
            "body_v",
            &NormalValue::Float32Array(vec![1.0, 0.0, 0.0]),
        )
        .await;
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: v0.version_id.clone(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new(schema::CHUNK_SOURCE_ID_FIELD, source_id_cid),
                DAGLink::new(schema::CHUNK_SOURCE_CID_FIELD, source_cid_cid),
                DAGLink::new(schema::CHUNK_TEXT_FIELD, text_cid),
                DAGLink::new(schema::CHUNK_HASH_FIELD, hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let (_cid, outcome) = merge_block(&peer, &block).await;
        assert!(
            !matches!(
                outcome,
                MergeOutcome::Skipped { ref reason, .. }
                    if reason.contains("unactivated embedding generation")
            ),
            "v0 1030 hops behind active version must be classified as ancestor, not deferred: {outcome:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn local_switch_to_new_url_and_sync_to_configured_peer_converges() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server_a, _requests_a) = start_counting_embedder();
        let (server_b, requests_b) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server_a.url());

        let author = node();
        let created = author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_col = created
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let chunk_col_id = created
            .into_iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection")
            .collection_id;

        // Configure peer with `server_b.url()` as its trusted node embedding endpoint.
        let peer_store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let peer = Node {
            db: Arc::new(
                db::DB::from_arc_with_options(
                    peer_store.clone(),
                    db::DbOptions::new().with_embedding_url(server_b.url()),
                )
                .unwrap(),
            ),
            blockstore: Arc::new(blockstore::DefraBlockstore::new(peer_store, false)),
        };
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();

        // Create an Article on author (embedded via server_a) and replicate parent + chunk to peer.
        let mut parent_doc = document::Document::new(Arc::new(article_col.clone()));
        parent_doc
            .set("title", NormalValue::String("url-switch".into()))
            .unwrap();
        parent_doc
            .set("body", NormalValue::String("Switch endpoint URL paragraph.".into()))
            .unwrap();
        let parent_id = db::AutoCommitMutator::new(author.db.clone())
            .create("Article", parent_doc)
            .await
            .unwrap()
            .doc_id
            .to_string();
        let parent_cid = composite_head_cid(&author, &parent_id).await;
        let v0_chunk_id = {
            let txn = author.db.new_txn(true).await.unwrap();
            let col = author
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()[0]
                .id()
                .unwrap()
                .to_string()
        };
        let v0_chunk_cid = composite_head_cid(&author, &v0_chunk_id).await;
        assert!(
            replicate_composite_block(&author, &peer, &parent_cid, &article_col.collection_id)
                .await
                .is_merged()
        );
        assert!(
            replicate_composite_block(&author, &peer, &v0_chunk_cid, &chunk_col_id)
                .await
                .is_merged()
        );

        // Switch author locally from server_a to server_b (new provider, model, URL, dimensions).
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server_b.url()
        );
        requests_b.store(0, Ordering::SeqCst);
        author
            .db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .expect("local switch to a new configured URL must succeed");
        assert!(
            requests_b.load(Ordering::SeqCst) > 0,
            "local switch must re-embed via the new URL"
        );
        let switched = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched on author");

        // Sync the switched definition to peer (configured with server_b.url()) and activate it.
        sync_definition(&author, &peer, switched.version_id()).await;
        peer.db
            .set_active_collection_version(switched.version_id())
            .await
            .expect("configured peer must activate synced switch pointing to its node embedding URL");

        let author_ids: Vec<String> = {
            let txn = author.db.new_txn(true).await.unwrap();
            switched
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
                .into_iter()
                .map(|d| d.id().unwrap().to_string())
                .collect()
        };
        let peer_ids: Vec<String> = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
                .into_iter()
                .map(|d| d.id().unwrap().to_string())
                .collect()
        };
        assert_eq!(author_ids.len(), 1);
        assert_eq!(
            author_ids, peer_ids,
            "author and configured peer must converge on the exact same chunk DocID"
        );
    })
    .unwrap();
}

/// The conflicts the regolith store under `store` has counted.
fn conflicts(store: &storage::RegolithStore) -> u64 {
    storage::corekv::Store::transaction_stats_handle(store)
        .expect("regolith reports its transaction statistics")
        .snapshot()
        .conflict_reasons
        .values()
        .sum()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn implicit_switch_retries_after_a_conflict_on_its_chunk_scan() {
    workers::block_on(async {
        use crate::common::competing_store::{namespaced, CompetingStore};
        use query::mutator::DocMutator as _;
        use storage::corekv::{IterOptions, Iterator as _};
        use storage::namespace::Namespace;

        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let (store, control) =
            CompetingStore::over(Arc::new(storage::RegolithStore::in_memory().unwrap()));
        let local = Arc::new(db::DB::new(store).unwrap());
        let created = local
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_schema = Arc::new(
            created
                .into_iter()
                .find(|c| c.name == "Article")
                .expect("Article"),
        );

        const ARTICLES: usize = 40;
        let mutator = db::AutoCommitMutator::new(local.clone());
        for i in 0..ARTICLES {
            let mut doc = document::Document::new(Arc::clone(&article_schema));
            doc.set("title", NormalValue::String(format!("init-{i}")))
                .unwrap();
            doc.set(
                "body",
                NormalValue::String(format!("Initial article body {i}.")),
            )
            .unwrap();
            mutator.create("Article", doc).await.unwrap();
        }

        // A competitor stores a chunk's live document again between the scan
        // of the switch attempt that would commit and its commit, so that
        // attempt conflicts on the range it read.
        let chunks = local
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("chunk collection");
        let (key, value) = {
            let txn = local.new_txn(true).await.unwrap();
            let datastore = txn.datastore().unwrap();
            let live_prefix =
                [storage::keys::DOC_KEY_PREFIX, chunks.collection_id().as_bytes(), b"/"].concat();
            let mut live = datastore
                .iterator(IterOptions::new().with_prefix(live_prefix))
                .await
                .unwrap();
            let pair = live.next().await.unwrap().expect("a live chunk");
            live.close().await.unwrap();
            (pair.key.to_vec(), pair.value.to_vec())
        };
        control
            .write
            .store(Some((namespaced(Namespace::Datastore, &key), value)));
        control.owed.store(1, Ordering::SeqCst);
        let before = conflicts(&control.inner);

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        local
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .expect("an implicit embedding switch reruns a conflicted attempt");
        assert_eq!(
            control.owed.load(Ordering::SeqCst),
            0,
            "the competitor committed during the switch"
        );
        assert!(
            conflicts(&control.inner) > before,
            "the switch's attempt conflicted with the competitor"
        );

        let switched = local
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched chunk collection");
        let chunks = {
            let txn = local.new_txn(true).await.unwrap();
            switched
                .get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(chunks.len(), ARTICLES);
        for chunk in &chunks {
            assert_eq!(
                chunk.collection_version_id(),
                Some(switched.version_id()),
                "every chunk is on the switched generation"
            );
            assert_eq!(
                chunk.get("body_v").and_then(NormalValue::scalar_array_len),
                Some(2),
                "every chunk has a 2-dim replacement vector"
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn encrypted_late_old_gen_chunk_drops_without_dek() {
    workers::block_on(async {
        let (_author, peer, v0) = setup_embedded_nodes().await;
        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        peer.db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();

        // Build a late V0 chunk whose `_sourceID` field block is encrypted (with no
        // DEK or KMS on peer): `prepare_chunk_merge` must NOT try to decrypt `_sourceID`
        // or return `NeedsDecryptionKey`; it must hand off cleanly to drop the late block.
        let dummy_enc_cid = Cid::try_from(v0.version_id.as_str()).unwrap();
        let mut enc_source_id_block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: schema::CHUNK_SOURCE_ID_FIELD.to_string(),
                priority: 1,
                collection_version_id: v0.version_id.clone(),
                data: vec![0xde, 0xad, 0xbe, 0xef],
            }),
            Vec::new(),
            Vec::new(),
        );
        enc_source_id_block.encryption = Some(dummy_enc_cid);
        let enc_source_id_bytes = enc_source_id_block.to_dag_cbor().unwrap();
        let enc_source_id_cid = enc_source_id_block.generate_cid().unwrap();
        peer.blockstore
            .put(&enc_source_id_cid, &enc_source_id_bytes)
            .await
            .unwrap();

        let text = "Encrypted late paragraph.".to_string();
        let hash = db::chunk::hash::text_hash(&text);
        let source_cid_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_SOURCE_CID_FIELD,
            &NormalValue::String("bafy-src-enc".into()),
        )
        .await;
        let text_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_TEXT_FIELD,
            &NormalValue::String(text),
        )
        .await;
        let hash_cid = store_lww_field(
            &peer,
            &v0.version_id,
            schema::CHUNK_HASH_FIELD,
            &NormalValue::String(hash),
        )
        .await;
        let vec_cid = store_lww_field(
            &peer,
            &v0.version_id,
            "body_v",
            &NormalValue::Float32Array(vec![1.0, 0.0, 0.0]),
        )
        .await;
        let late_chunk = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: v0.version_id.clone(),
                priority: 1,
                status: 1,
            }),
            Vec::new(),
            vec![
                DAGLink::new(schema::CHUNK_SOURCE_ID_FIELD, enc_source_id_cid),
                DAGLink::new(schema::CHUNK_SOURCE_CID_FIELD, source_cid_cid),
                DAGLink::new(schema::CHUNK_TEXT_FIELD, text_cid),
                DAGLink::new(schema::CHUNK_HASH_FIELD, hash_cid),
                DAGLink::new("body_v", vec_cid),
            ],
        );
        let bytes = late_chunk.to_dag_cbor().unwrap();
        let cid = late_chunk.generate_cid().unwrap();
        peer.blockstore.put(&cid, &bytes).await.unwrap();

        let handler = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone());
        let outcome = handler
            .handle_block(
                &cid,
                &bytes,
                BlockMetadata::normal("", &v0.collection_id, "peer-did", Some("peer"), false),
            )
            .await
            .expect("encrypted late old-gen chunk must drop cleanly without NeedsDecryptionKey");
        assert!(
            matches!(outcome, MergeOutcome::Skipped { terminal: true, .. }),
            "expected terminal drop for encrypted late old-gen chunk, got {outcome:?}"
        );
        assert_eq!(handler.deferred_composites(), 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn synced_switch_with_unheld_target_policy_is_refused_before_activation() {
    workers::block_on(async {
        use storage::corekv::Key as _;

        let (author, peer, _v0) = setup_embedded_nodes().await;
        let to_v1 = r#"[
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"},
            {"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"},
            {"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}
        ]"#;
        author
            .db
            .patch_collection(&RequestContext::ambient(), to_v1, None)
            .await
            .unwrap();
        let v1 = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("v1");
        sync_definition(&author, &peer, v1.version_id()).await;

        // Simulate a synced target version whose policy_cid is bound without the local policy.
        {
            let txn = peer.db.new_txn(false).await.unwrap();
            let systemstore = txn.systemstore().unwrap();
            let key = storage::keys::systemstore::CollectionKey::new(v1.version_id());
            let mut stored: CollectionVersion = serde_json::from_slice(
                &systemstore.get(&key.bytes()).await.unwrap().expect("v1"),
            )
            .unwrap();
            stored.policy = None;
            stored.policy_cid =
                Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi".into());
            systemstore
                .set(&key.bytes(), &serde_json::to_vec(&stored).unwrap())
                .await
                .unwrap();
            drop(systemstore);
            txn.force_commit().await.unwrap();
        }

        let err = peer
            .db
            .set_active_collection_version(v1.version_id())
            .await
            .expect_err("activating a synced switch with unheld target policy must be refused");
        assert!(
            matches!(err, db::Error::CollectionVersionPolicyNotHeld { .. }),
            "expected CollectionVersionPolicyNotHeld, got {err:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn late_old_gen_chunk_waits_for_unmerged_source_cid_and_redrives_after_batch_commit() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, _requests) = start_counting_embedder();
        let sdl = embedded_sdl_for(&server.url());
        let author = node();
        let created = author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let peer = node();
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_col = created
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let v0 = created
            .into_iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection");

        // Author creates an initial Article on V0; replicate parent + chunk to peer.
        let author_mut = db::AutoCommitMutator::new(author.db.clone());
        let mut initial = document::Document::new(Arc::new(article_col.clone()));
        initial
            .set("title", NormalValue::String("wait-source".into()))
            .unwrap();
        initial
            .set("body", NormalValue::String("Initial paragraph.".into()))
            .unwrap();
        let parent_doc_id = author_mut
            .create("Article", initial)
            .await
            .unwrap()
            .doc_id;
        let parent_id = parent_doc_id.to_string();
        let parent_genesis_cid = composite_head_cid(&author, &parent_id).await;
        assert!(
            replicate_composite_block(
                &author,
                &peer,
                &parent_genesis_cid,
                &article_col.collection_id,
            )
            .await
            .is_merged()
        );

        // Peer switches to V1 (m2, 2-dim) while author remains on V0.
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        peer.db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();

        // Author updates the Article on V0 (producing a new parent commit `sourceCID_2`
        // and a new V0 chunk referencing `sourceCID_2`).
        let mut updated = document::Document::new(Arc::new(article_col.clone()));
        updated.set_id(parent_doc_id);
        updated
            .set("body", NormalValue::String("Updated late paragraph.".into()))
            .unwrap();
        let mut modified = rapidhash::RapidHashSet::default();
        modified.insert("body".to_string());
        author_mut
            .update("Article", updated, modified)
            .await
            .unwrap();
        let parent_update_cid = composite_head_cid(&author, &parent_id).await;
        let late_v0_chunk_id = {
            let txn = author.db.new_txn(true).await.unwrap();
            let col = author
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
                .into_iter()
                .find(|doc| {
                    doc.get(schema::CHUNK_TEXT_FIELD)
                        .and_then(NormalValue::as_str)
                        == Some("Updated late paragraph.")
                })
                .expect("updated chunk on author")
                .id()
                .unwrap()
                .to_string()
        };
        let late_v0_chunk_cid = composite_head_cid(&author, &late_v0_chunk_id).await;

        let handler = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone());

        let copy_composite = |cid: Cid| {
            let author_bs = author.blockstore.clone();
            let peer_bs = peer.blockstore.clone();
            async move {
                let bytes = author_bs.get(&cid).await.unwrap().expect("composite");
                let block = Block::from_dag_cbor(&bytes).unwrap();
                for link in block.links.iter().flatten() {
                    let field = author_bs.get(&link.link).await.unwrap().expect("linked");
                    peer_bs.put(&link.link, &field).await.unwrap();
                }
                peer_bs.put(&cid, &bytes).await.unwrap();
                bytes
            }
        };

        // Deliver ONLY the late V0 chunk BEFORE the parent update composite:
        // it must defer on `WaitKey::Block(sourceCID_2)` rather than getting stranded.
        let late_bytes = copy_composite(late_v0_chunk_cid).await;
        let late_outcome = handler
            .handle_block(
                &late_v0_chunk_cid,
                &late_bytes,
                BlockMetadata::normal("", &v0.collection_id, "peer-did", Some("peer"), false),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                late_outcome,
                MergeOutcome::Skipped {
                    ref reason,
                    terminal: false
                } if reason.contains("parent commit has not merged")
            ),
            "expected late chunk to wait for unmerged sourceCID, got {late_outcome:?}"
        );
        assert_eq!(
            handler.deferred_composites(),
            1,
            "late chunk must be indexed on WaitKey::Block(sourceCID)"
        );

        // The parent update commits through the batch path, which must wake
        // the chunk waiting on the linked source field, not the composite CID.
        let parent_outcomes = handler
            .try_batch_merge(&[defra_core::merge::MergeBlock {
                cid: parent_update_cid,
                block_data: copy_composite(parent_update_cid).await,
                doc_id: parent_id,
                collection_id: article_col.collection_id,
                creator: "peer-did".into(),
                sender_peer: Some("peer".into()),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            }])
            .await
            .expect("parent must commit in the batch transaction");
        assert!(
            matches!(parent_outcomes.as_slice(), [Ok(outcome)] if outcome.is_merged()),
            "expected parent update merge, got {parent_outcomes:?}"
        );
        handler.redrive_deferred().await;
        assert_eq!(
            handler.deferred_composites(),
            0,
            "merging parent update must release and re-drive late chunk waiting on sourceCID"
        );
        let peer_chunks = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert!(
            peer_chunks.iter().any(|doc| {
                doc.get(schema::CHUNK_TEXT_FIELD)
                    .and_then(NormalValue::as_str)
                    == Some("Updated late paragraph.")
                    && doc.get("body_v").and_then(NormalValue::scalar_array_len) == Some(2)
            }),
            "re-driven late chunk must be replaced under active V1 with a 2-dim vector"
        );
    })
    .unwrap();
}

/// A late old-generation chunk from an earlier `sourceCID` reconciles against
/// live active-generation chunks with the same `(parent, hash)` instead of
/// creating a duplicate live chunk (e.g., when a parent removed and later
/// reintroduced the same paragraph under the active generation).
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
#[test]
fn late_old_gen_chunk_reconciles_against_live_active_chunk_with_same_parent_and_hash() {
    workers::block_on(async {
        use query::mutator::DocMutator as _;

        let (server, requests) = start_counting_embedder();
        let author = node();
        let peer = node();
        let sdl = embedded_sdl_for(&server.url());
        let created = author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let article_col = created
            .iter()
            .find(|c| c.name == "Article")
            .expect("Article")
            .clone();
        let chunk_col_id = created
            .iter()
            .find(|c| c.name == "Article__body_chunk")
            .expect("chunk collection")
            .collection_id
            .clone();

        // Author (V0) creates Article with text P (`sourceCID_1`), producing a V0 chunk.
        let author_mut = db::AutoCommitMutator::new(author.db.clone());
        let mut parent = document::Document::new(Arc::new(article_col.clone()));
        parent
            .set("title", NormalValue::String("reintroduce".into()))
            .unwrap();
        parent
            .set(
                "body",
                NormalValue::String("Reintroduced paragraph.".into()),
            )
            .unwrap();
        let parent_doc_id = author_mut
            .create("Article", parent)
            .await
            .unwrap()
            .doc_id;
        let parent_id = parent_doc_id.to_string();
        let parent_genesis_cid = composite_head_cid(&author, &parent_id).await;
        let late_v0_chunk_id = {
            let txn = author.db.new_txn(true).await.unwrap();
            let col = author
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()[0]
                .id()
                .unwrap()
                .to_string()
        };
        let late_v0_chunk_cid = composite_head_cid(&author, &late_v0_chunk_id).await;

        // Replicate ONLY the parent genesis to peer (hold back the V0 chunk).
        assert!(
            replicate_composite_block(
                &author,
                &peer,
                &parent_genesis_cid,
                &article_col.collection_id,
            )
            .await
            .is_merged()
        );

        // Peer switches to V1 (m2, 2-dim).
        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        peer.db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();

        // Peer removes P (`sourceCID_2`) and then reintroduces P (`sourceCID_3`)
        // under active V1, creating a live V1 chunk for `(parent, hash)` with `sourceCID_3`.
        let peer_mut = db::AutoCommitMutator::new(peer.db.clone());
        let mut modified = rapidhash::RapidHashSet::default();
        modified.insert("body".to_string());
        let mut remove_doc = document::Document::new(Arc::new(article_col.clone()));
        remove_doc.set_id(parent_doc_id.clone());
        remove_doc
            .set("body", NormalValue::String("Temporary text.".into()))
            .unwrap();
        peer_mut
            .update("Article", remove_doc, modified.clone())
            .await
            .unwrap();
        let mut reintroduce_doc = document::Document::new(Arc::new(article_col.clone()));
        reintroduce_doc.set_id(parent_doc_id);
        reintroduce_doc
            .set(
                "body",
                NormalValue::String("Reintroduced paragraph.".into()),
            )
            .unwrap();
        peer_mut
            .update("Article", reintroduce_doc, modified)
            .await
            .unwrap();

        let chunks_before = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(chunks_before.len(), 1);
        let winning_source_cid = chunks_before[0]
            .get(schema::CHUNK_SOURCE_CID_FIELD)
            .and_then(NormalValue::as_str)
            .expect("winning sourceCID")
            .to_owned();
        let winning_doc_id = chunks_before[0].id().unwrap().to_string();

        // Now deliver the late V0 chunk from earlier `sourceCID_1`: reconciliation
        // must see the live active-generation chunk for the same `(parent, hash)`
        // whose `sourceCID_3` wins, merge without calling the embedder, and keep
        // strictly one live chunk.
        requests.store(0, Ordering::SeqCst);
        let outcome =
            replicate_composite_block(&author, &peer, &late_v0_chunk_cid, &chunk_col_id).await;
        assert!(
            outcome.is_merged(),
            "late V0 chunk for already-held (parent, hash) must merge cleanly, got {outcome:?}"
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "reconciled late chunk must not invoke the embedder when an existing V1 chunk wins"
        );
        let chunks_after = {
            let txn = peer.db.new_txn(true).await.unwrap();
            let col = peer
                .db
                .get_collection("Article__body_chunk")
                .unwrap()
                .unwrap();
            col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap()
        };
        assert_eq!(
            chunks_after.len(),
            1,
            "late old-gen chunk must not create a duplicate live chunk for the same (parent, hash)"
        );
        assert_eq!(chunks_after[0].id().unwrap().to_string(), winning_doc_id);
        assert_eq!(
            chunks_after[0]
                .get(schema::CHUNK_SOURCE_CID_FIELD)
                .and_then(NormalValue::as_str),
            Some(winning_source_cid.as_str())
        );
    })
    .unwrap();
}

/// Synced post-switch descendant definitions carrying inherited unchanged
/// embedding settings are accepted, while changing settings without advancing
/// `embeddingGeneration` or advancing `embeddingGeneration` without changing
/// settings are both rejected.
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
#[test]
fn synced_post_switch_descendant_validates_inherited_vs_changed_settings() {
    workers::block_on(async {
        let (server, _requests) = start_counting_embedder();
        let author = node();
        let peer = node();
        let sdl = embedded_sdl_for(&server.url());
        author
            .db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        peer.db
            .add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();

        let patch = format!(
            r#"[
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
                {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
                {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
            ]"#,
            server.url()
        );
        author
            .db
            .patch_collection(&RequestContext::ambient(), &patch, None)
            .await
            .unwrap();
        let switched = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .expect("switched on author");
        sync_definition(&author, &peer, switched.version_id()).await;
        peer.db
            .set_active_collection_version(switched.version_id())
            .await
            .unwrap();
        let switched_cid = Cid::try_from(switched.version_id()).unwrap();

        // 1. Valid post-switch descendant with inherited generation + unchanged settings.
        let inherited_built = schema::generate_collection_block_full_with_query(
            None,
            &[],
            3,
            &[switched_cid],
            None,
            None,
            schema::Commitments::of(switched.schema()),
        )
        .expect("build inherited descendant block");
        let inherited_block = Block::from_dag_cbor(&inherited_built.bytes).unwrap();
        let (_, inherited_outcome) = merge_block(&peer, &inherited_block).await;
        assert!(
            inherited_outcome.is_merged(),
            "post-switch descendant with inherited unchanged embedding settings must merge, got {inherited_outcome:?}"
        );

        // 2. Invalid: changed model while reusing predecessor's embeddingGeneration.
        let mut changed_same_gen = switched.schema().clone();
        changed_same_gen.vector_embeddings[0].model = "m3".to_string();
        let bad_same_gen_built = schema::generate_collection_block_full_with_query(
            None,
            &[],
            4,
            &[switched_cid],
            None,
            None,
            schema::Commitments::of(&changed_same_gen),
        )
        .expect("build bad same-generation block");
        let bad_same_gen_block = Block::from_dag_cbor(&bad_same_gen_built.bytes).unwrap();
        let (_, same_gen_outcome) = merge_block(&peer, &bad_same_gen_block).await;
        assert!(
            matches!(same_gen_outcome, MergeOutcome::Rejected { .. }),
            "changed embedding settings with same embeddingGeneration must be rejected, got {same_gen_outcome:?}"
        );

        // 3. Invalid: bumped embeddingGeneration while keeping embedding settings unchanged.
        let mut noop_bump = switched.schema().clone();
        noop_bump.embedding_generation = Some(
            schema::embedding_generation_id(
                switched.version_id(),
                &noop_bump.vector_embeddings,
                &noop_bump.indexes,
            )
            .expect("generation id"),
        );
        let bad_noop_built = schema::generate_collection_block_full_with_query(
            None,
            &[],
            5,
            &[switched_cid],
            None,
            None,
            schema::Commitments::of(&noop_bump),
        )
        .expect("build bad no-op bump block");
        let bad_noop_block = Block::from_dag_cbor(&bad_noop_built.bytes).unwrap();
        let (_, noop_outcome) = merge_block(&peer, &bad_noop_block).await;
        assert!(
            matches!(noop_outcome, MergeOutcome::Rejected { .. }),
            "new embeddingGeneration with unchanged settings must be rejected, got {noop_outcome:?}"
        );
    })
    .unwrap();
}

/// Delivers a late old-generation chunk as the two blocks a late peer writes, in one batch.
async fn deliver_late_old_gen_pair_in_one_batch(vector_first: bool) {
    use query::mutator::DocMutator as _;

    const TEXT: &str = "Replaced on arrival paragraph.";
    let (server, _requests) = start_counting_embedder();
    let sdl = embedded_sdl_for(&server.url());
    let author = node();
    let created = author
        .db
        .add_collection(&RequestContext::ambient(), &sdl)
        .await
        .unwrap();
    let article_col = created
        .iter()
        .find(|c| c.name == "Article")
        .expect("Article")
        .clone();
    let v0 = created
        .into_iter()
        .find(|c| c.name == "Article__body_chunk")
        .expect("chunk collection");

    // The late peer works on V0: its vector arrives as a second block after the commit.
    let author_mut = db::AutoCommitMutator::new(author.db.clone());
    let mut article = document::Document::new(Arc::new(article_col.clone()));
    article
        .set("title", NormalValue::String("late".into()))
        .unwrap();
    article
        .set("body", NormalValue::String(TEXT.into()))
        .unwrap();
    let parent_doc_id = author_mut.create("Article", article).await.unwrap().doc_id;
    let parent_genesis_cid = composite_head_cid(&author, &parent_doc_id.to_string()).await;
    let late_chunk_id = {
        let txn = author.db.new_txn(true).await.unwrap();
        let col = author
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .unwrap();
        col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
            .await
            .unwrap()
            .into_iter()
            .find(|doc| {
                doc.get(schema::CHUNK_TEXT_FIELD)
                    .and_then(NormalValue::as_str)
                    == Some(TEXT)
            })
            .expect("late chunk on author")
            .id()
            .unwrap()
            .to_string()
    };
    let late_chunk_cid = composite_head_cid(&author, &late_chunk_id).await;
    // On this branch a chunk's vector is a second write after the commit.
    author.db.drain_chunk_embeddings().await.unwrap();
    let late_vector_cid = composite_head_cid(&author, &late_chunk_id).await;
    assert_ne!(
        late_vector_cid, late_chunk_cid,
        "the vector write is a second block of the late chunk"
    );

    let peer = node();
    peer.db
        .add_collection(&RequestContext::ambient(), &sdl)
        .await
        .unwrap();
    assert!(replicate_composite_block(
        &author,
        &peer,
        &parent_genesis_cid,
        &article_col.collection_id,
    )
    .await
    .is_merged());
    // Peer switches to V1 (m2, 2-dim) while the author stays on V0.
    let patch = format!(
        r#"[
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{}"}},
            {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
        ]"#,
        server.url()
    );
    peer.db
        .patch_collection(&RequestContext::ambient(), &patch, None)
        .await
        .unwrap();
    let v1 = peer
        .db
        .get_collection("Article__body_chunk")
        .unwrap()
        .expect("switched chunk collection");

    // Copy both blocks into the peer's blockstore without merging: the batch below delivers them.
    let mut block_bytes = Vec::new();
    for cid in [late_chunk_cid, late_vector_cid] {
        let bytes = author
            .blockstore
            .get(&cid)
            .await
            .unwrap()
            .expect("late chunk block");
        let block = Block::from_dag_cbor(&bytes).unwrap();
        for link in block.links.iter().flatten() {
            let field = author
                .blockstore
                .get(&link.link)
                .await
                .unwrap()
                .expect("linked field block");
            peer.blockstore.put(&link.link, &field).await.unwrap();
        }
        peer.blockstore.put(&cid, &bytes).await.unwrap();
        block_bytes.push((cid, bytes, block));
    }
    let (create_cid, create_bytes, create_block) = &block_bytes[0];
    let (vector_block_cid, vector_bytes, vector_block) = &block_bytes[1];
    assert!(
        !create_block
            .links
            .iter()
            .flatten()
            .any(|link| link.name == "body_v"),
        "the old-generation create carries no vector; the second block does"
    );
    assert!(
        !vector_block.links.iter().flatten().any(|link| [
            schema::CHUNK_SOURCE_ID_FIELD,
            schema::CHUNK_SOURCE_CID_FIELD,
            schema::CHUNK_TEXT_FIELD,
            schema::CHUNK_HASH_FIELD,
        ]
        .contains(&link.name.as_str())),
        "the later block restates only what it changed, never the chunk's identity"
    );
    assert!(
        vector_block
            .heads
            .as_deref()
            .is_some_and(|heads| heads.contains(create_cid)),
        "the later block builds on the create"
    );

    let merge_block_of = |cid: Cid, data: &[u8]| MergeBlock {
        cid,
        block_data: bytes::Bytes::copy_from_slice(data),
        doc_id: late_chunk_id.clone(),
        collection_id: v0.collection_id.clone(),
        creator: "peer-did".into(),
        sender_peer: Some("peer".into()),
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    };
    let create_merge = merge_block_of(*create_cid, create_bytes);
    let vector_merge = merge_block_of(*vector_block_cid, vector_bytes);

    let handler = DbMergeHandler::new(peer.db.clone(), peer.blockstore.clone());
    let results = if vector_first {
        handler
            .handle_block_batch(&[vector_merge, create_merge])
            .await
    } else {
        handler
            .handle_block_batch(&[create_merge, vector_merge])
            .await
    };

    // Neither block may fail, or the batch rolls its sibling's merge back.
    // The block merged first as the other's ancestor reports an applied "already merged" skip.
    assert_eq!(results.len(), 2, "one outcome per block of the batch");
    for result in &results {
        match result {
            Ok(outcome) => assert!(
                outcome.is_merged()
                    || matches!(
                        outcome,
                        MergeOutcome::Skipped {
                            reason,
                            terminal: true,
                        } if MergeOutcome::skip_reason_is_applied(reason)
                    ),
                "a late old-generation block is judged against its chunk, got {outcome:?}"
            ),
            Err(error) => panic!("a late old-generation block must not be refused: {error}"),
        }
    }
    // The replacement must actually be stored, not skipped twice as a duplicate.
    assert!(
        results
            .iter()
            .any(|result| result.as_ref().is_ok_and(MergeOutcome::is_merged)),
        "the batch stored the replacement instead of skipping both blocks as already merged"
    );

    let chunks = {
        let txn = peer.db.new_txn(true).await.unwrap();
        let col = peer
            .db
            .get_collection("Article__body_chunk")
            .unwrap()
            .unwrap();
        col.get_all_with_datastore(&txn.datastore().unwrap(), &txn.systemstore().unwrap())
            .await
            .unwrap()
    };
    assert_eq!(
        chunks.len(),
        1,
        "one ready chunk per paragraph, and none under the old generation"
    );
    assert_eq!(
        chunks[0].collection_version_id(),
        Some(v1.version_id()),
        "the stored chunk is the active generation's replacement"
    );
    assert_eq!(
        chunks[0]
            .get(schema::CHUNK_TEXT_FIELD)
            .and_then(NormalValue::as_str),
        Some(TEXT)
    );
    assert_eq!(
        chunks[0]
            .get("body_v")
            .and_then(NormalValue::scalar_array_len),
        Some(2),
        "the replacement carries the active generation's vector"
    );
}

/// A late old-generation chunk arriving as two blocks of one batch is stored replaced.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn a_late_old_gen_chunk_arriving_as_two_blocks_of_one_batch_is_stored_replaced() {
    workers::block_on(async {
        deliver_late_old_gen_pair_in_one_batch(false).await;
        deliver_late_old_gen_pair_in_one_batch(true).await;
    })
    .unwrap();
}
