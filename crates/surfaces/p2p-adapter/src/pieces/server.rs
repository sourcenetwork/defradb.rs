//! The answer side of the pinc pieces stream protocol.

use std::ops::Range;
use std::sync::Arc;

use acp::Identity;
use p2p::access::{
    BlockAcpMeta, BlockClass, BlockClassifier, LateBoundServeAcp, PeerReadGate, PeerReadVerdict,
    ReplicatorRegistry, ReplyBudget,
};
use p2p::transport::PeerId;
use query::fetcher::{BlobHeld, BlobMissing};
use regolith::sync::OnceCell;
use storage::stores::piece_layout::CAP;
use storage::stores::piece_range::ValueRange;

use super::message::{PieceReply, PieceRequest, Want};

/// The app's check once the peer has read whether one is installed.
pub(crate) type LatePeerReads = Arc<OnceCell<Option<Arc<dyn PeerReadGate>>>>;

pub(crate) struct PieceServer {
    db: Arc<db::DB>,
    classifier: Arc<dyn BlockClassifier>,
    serve: Arc<LateBoundServeAcp>,
    replicators: Arc<OnceCell<Arc<ReplicatorRegistry>>>,
    merges: Arc<OnceCell<Arc<db::merge::DbMergeHandler>>>,
    peer_reads: LatePeerReads,
}

impl PieceServer {
    pub(crate) fn new(
        db: Arc<db::DB>,
        classifier: Arc<dyn BlockClassifier>,
        serve: Arc<LateBoundServeAcp>,
        replicators: Arc<OnceCell<Arc<ReplicatorRegistry>>>,
        merges: Arc<OnceCell<Arc<db::merge::DbMergeHandler>>>,
        peer_reads: LatePeerReads,
    ) -> Self {
        Self {
            db,
            classifier,
            serve,
            replicators,
            merges,
            peer_reads,
        }
    }

    pub(crate) async fn answer(&self, peer: &PeerId, request: PieceRequest) -> PieceReply {
        let budget = ReplyBudget::start();
        let PieceRequest {
            doc_id,
            block,
            root,
            want,
        } = request;
        // The node is still starting and cannot decide access yet, so this is no refusal.
        let (Some(merges), Some(_), Some(_), Some(_)) = (
            self.merges.get(),
            self.serve.get(),
            self.replicators.get(),
            self.peer_reads.get(),
        ) else {
            return PieceReply::Missing;
        };
        let classifier = Arc::clone(&self.classifier);
        let indexed = workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move { classifier.classify_indexed(&block).await },
        )
        .await;
        // Refuse from the index where it can tell, so a refusal reads no block.
        let mut allowed = None;
        if let Ok(Some(BlockClass::Data(meta))) = indexed {
            if !self.allows(peer, &doc_id, &meta).await {
                return refused(&doc_id);
            }
            allowed = Some(meta);
        }
        let pool_db = Arc::clone(&self.db);
        let classifier = Arc::clone(&self.classifier);
        let loaded = workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move {
                let txn = pool_db.new_txn(true).await?;
                let data: db::error::Result<_> =
                    async { Ok(txn.blockstore()?.get(&block.to_bytes()).await?) }.await;
                let _ = txn.discard();
                let Some(data) = data? else {
                    return Ok(None);
                };
                let BlockClass::Data(meta) = classifier.classify(&block, &data).await else {
                    return Ok(None);
                };
                db::error::Result::Ok(Some((meta, data.to_vec())))
            },
        )
        .await;
        // A refusal ends the peer's request, so a failed read must not look like one.
        let (meta, data) = match loaded {
            Ok(Ok(Some(loaded))) => loaded,
            Ok(Ok(None)) => return refused(&doc_id),
            Ok(Err(error)) => {
                tracing::warn!(%error, "pieces block read failed");
                return PieceReply::Missing;
            }
            Err(error) => {
                tracing::warn!(%error, "pieces storage work did not finish");
                return PieceReply::Missing;
            }
        };
        // The index names no single collection for a block another collection's
        // document also claims; the block itself does.
        if allowed.as_ref() != Some(&meta) && !self.allows(peer, &doc_id, &meta).await {
            return refused(&doc_id);
        }
        // Asked last, and for a full replicator too: the app may refuse what the node allows.
        if !self.app_allows(peer, &doc_id, &meta, &budget).await {
            return refused(&doc_id);
        }
        let pool_db = Arc::clone(&self.db);
        let merges = Arc::clone(merges);
        let served = workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move {
                answer_stored(&pool_db, &merges, &doc_id, (block, &data), root, want).await
            },
        )
        .await;
        match served {
            Ok(reply) => reply,
            Err(error) => {
                tracing::warn!(%error, "pieces storage work did not finish");
                PieceReply::Missing
            }
        }
    }

    /// Whether `peer` may read `doc_id` through the block `meta` describes.
    async fn allows(&self, peer: &PeerId, doc_id: &str, meta: &BlockAcpMeta) -> bool {
        if !meta.doc_ids.iter().any(|id| id == doc_id) {
            return false;
        }
        let (Some(registry), Some(serve)) = (self.replicators.get(), self.serve.get()) else {
            return false;
        };
        if registry.is_full_replicator(&meta.collection_id, peer.as_str()) {
            return true;
        }
        let identity = match serve.resolver.resolve(peer).await {
            Some(did) => Identity::Authenticated(did),
            None => Identity::Anonymous,
        };
        // The gate allows a block readable through any of its documents.
        let narrowed = BlockAcpMeta {
            doc_ids: vec![doc_id.to_owned()],
            ..meta.clone()
        };
        serve.gate.may_read(&identity, &narrowed).await
    }

    /// Asked for every answer, so a peer that loses access gets no further piece.
    async fn app_allows(
        &self,
        peer: &PeerId,
        doc_id: &str,
        meta: &BlockAcpMeta,
        budget: &ReplyBudget,
    ) -> bool {
        let gate = match self.peer_reads.get() {
            Some(Some(gate)) => gate,
            Some(None) => return true,
            None => return false,
        };
        gate.decide(peer.as_str(), &meta.collection_id, Some(doc_id), budget)
            .await
            != PeerReadVerdict::Refused
    }
}

/// Every refusal before the value is reached carries the same text.
fn refused(doc_id: &str) -> PieceReply {
    PieceReply::Refused(format!("document not found or not authorized: {doc_id}"))
}

async fn answer_stored(
    db: &Arc<db::DB>,
    merges: &db::merge::DbMergeHandler,
    doc_id: &str,
    (block, data): (cid::Cid, &[u8]),
    root: cid::Cid,
    want: Want,
) -> PieceReply {
    let Ok(root) = defra_core::ListRoot::from_cid(&root) else {
        return PieceReply::Missing;
    };
    let txn = match db.new_txn(true).await {
        Ok(txn) => txn,
        Err(error) => {
            tracing::warn!(%error, "pieces ownership read did not open");
            return PieceReply::Missing;
        }
    };
    let store = db.piece_store().clone();
    let held: db::error::Result<_> = async {
        let systemstore = txn.systemstore()?;
        if !merges
            .block_names_list(&systemstore, &block, data, root)
            .await?
        {
            return Ok(BlobHeld::NotHere(BlobMissing::List));
        }
        db::read::blob::held_list(&systemstore, &store, root, doc_id, |stored| {
            wanted_ranges(want, stored)
        })
        .await
    }
    .await;
    let _ = txn.discard();
    let list = match held {
        Ok(BlobHeld::Here(list)) => list,
        Ok(BlobHeld::NotHere(_)) => return PieceReply::Missing,
        Err(error) => {
            tracing::warn!(%error, "pieces storage read failed");
            return PieceReply::Missing;
        }
    };
    match want {
        Want::List => PieceReply::Bytes(list.encode()),
        Want::Stored { start, end } => {
            let size = list.total_len();
            let Some(len) = end.checked_sub(start) else {
                return PieceReply::BadRange { size };
            };
            if len == 0 || end > size || len > CAP as u64 {
                return PieceReply::BadRange { size };
            }
            match ValueRange::new(store, list).read(start, len).await {
                Ok(bytes) => PieceReply::Bytes(bytes),
                Err(error) => storage_failure(error),
            }
        }
    }
}

/// The stored bytes `want` reads for a value of `stored` bytes: none for a
/// request with no range, or with bounds the value refuses.
fn wanted_ranges(want: Want, stored: u64) -> Vec<Range<u64>> {
    match want {
        Want::List => Vec::new(),
        Want::Stored { start, end } => {
            let Some(len) = end.checked_sub(start) else {
                return Vec::new();
            };
            if len == 0 || end > stored || len > CAP as u64 {
                return Vec::new();
            }
            std::iter::once(start..end).collect()
        }
    }
}

/// A missing piece or list is the peer's answer; any other storage failure is
/// logged and still answers nothing is held.
fn storage_failure(error: storage::Error) -> PieceReply {
    if error.is_missing_piece() {
        return PieceReply::Missing;
    }
    tracing::warn!(%error, "pieces storage read failed");
    PieceReply::Missing
}
