use super::*;
use crate::sync::DocumentHeadProvider;
use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};

struct Versions;

#[async_trait]
impl DocumentHeadProvider for Versions {
    async fn get_document_heads(&self, _: &str) -> P2PResult<Vec<Cid>> {
        Ok(Vec::new())
    }
    async fn get_collection_heads(&self, _: &str) -> P2PResult<Vec<Cid>> {
        Ok(Vec::new())
    }
    async fn collection_id_for_version(&self, version: &str) -> P2PResult<Option<String>> {
        match version {
            "users-v1" | "users-v2" => Ok(Some("users".into())),
            "orders-v1" => Ok(Some("orders".into())),
            "broken" => Err(crate::error::Error::HeadProvider("storage failure".into())),
            _ => Ok(None),
        }
    }
}

#[nuclei::test(threads = 0)]
async fn fetched_heads_resolve_stable_identity_before_classification() {
    for (version, expected, explicit) in [
        ("users-v1", "users", true),
        ("users-v2", "users", true),
        ("orders-v1", "orders", false),
        ("unknown", "unknown", false),
    ] {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: version.into(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        let (tx, mut rx) = mpsc::channel(8);
        let context = DagFetchContext::new(
            "doc".into(),
            String::new(),
            String::new(),
            PeerId::new("peer".into()),
        )
        .with_explicit_replicator_collections(vec!["users".into(), "unknown".into()])
        .with_collection_resolver(Arc::new(Versions));
        emit_dag_ready(
            &tx,
            block.generate_cid().unwrap(),
            &context,
            &block.to_dag_cbor().unwrap(),
        )
        .await;
        match rx.recv().await.unwrap() {
            SyncEvent::DagReady {
                collection_id,
                is_explicit_replicator,
                ..
            } => {
                assert_eq!(collection_id, expected);
                assert_eq!(is_explicit_replicator, explicit);
            }
            other => panic!("expected DAG readiness, got {other:?}"),
        }
    }
}

#[nuclei::test(threads = 0)]
async fn fetched_head_lookup_failure_withholds_delivery() {
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "broken".into(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let (tx, mut rx) = mpsc::channel(8);
    let context = DagFetchContext::new(
        "doc".into(),
        String::new(),
        String::new(),
        PeerId::new("peer".into()),
    )
    .with_collection_resolver(Arc::new(Versions));
    let delivered = emit_dag_ready(
        &tx,
        block.generate_cid().unwrap(),
        &context,
        &block.to_dag_cbor().unwrap(),
    )
    .await;
    assert!(!delivered, "a withheld head must be reported to the caller");
    assert!(
        rx.try_recv().is_err(),
        "failed metadata must not emit a merge event"
    );
}

/// Fails the first lookup, then resolves like `Versions`.
struct FailsOnce(std::sync::atomic::AtomicU32);

#[async_trait]
impl DocumentHeadProvider for FailsOnce {
    async fn get_document_heads(&self, _: &str) -> P2PResult<Vec<Cid>> {
        Ok(Vec::new())
    }
    async fn get_collection_heads(&self, _: &str) -> P2PResult<Vec<Cid>> {
        Ok(Vec::new())
    }
    async fn collection_id_for_version(&self, version: &str) -> P2PResult<Option<String>> {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return Err(crate::error::Error::HeadProvider("transient".into()));
        }
        Versions.collection_id_for_version(version).await
    }
}

#[nuclei::test(threads = 0)]
async fn fetched_head_transient_lookup_failure_is_retried() {
    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "users-v2".into(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let (tx, mut rx) = mpsc::channel(8);
    let context = DagFetchContext::new(
        "doc".into(),
        String::new(),
        String::new(),
        PeerId::new("peer".into()),
    )
    .with_collection_resolver(Arc::new(FailsOnce(Default::default())));
    let delivered = emit_dag_ready(
        &tx,
        block.generate_cid().unwrap(),
        &context,
        &block.to_dag_cbor().unwrap(),
    )
    .await;
    assert!(delivered);
    match rx.recv().await.unwrap() {
        SyncEvent::DagReady { collection_id, .. } => assert_eq!(collection_id, "users"),
        other => panic!("expected DAG readiness, got {other:?}"),
    }
}
