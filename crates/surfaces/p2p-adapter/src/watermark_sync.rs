use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use db::block::compaction::{Checkpoint, CheckpointStore, CheckpointVerifier};
use defra_pinc::{InboundStream, Priority, StreamHandler, StreamProtocol, StreamRegistration};
use serde::{Deserialize, Serialize};
use storage::corekv::Store;

use crate::P2PErrorExt as _;
use defra_pinc::PincTransport;
use p2p::{
    access::{AccessMode, ReplicatorRegistry},
    P2PTransport,
};

const PROTOCOL: StreamProtocol = StreamProtocol {
    tag: b"/defradb/collection-watermark/1",
    priority: Priority::Sync,
    max_message: 4096,
    deadline: Duration::from_secs(15),
};
const MAX_REPLY: usize = p2p::sync::car::CAR_MAX_CHECKPOINT_BYTES + 256;

pub(crate) type Verifier = Arc<dyn CheckpointVerifier + Send + Sync>;

#[derive(Deserialize, Serialize)]
struct Request {
    collection: String,
    after: u64,
}

pub(crate) struct Watermarks<S>
where
    S: Store,
{
    db: Arc<db::DB<S>>,
    verifier: Verifier,
    access: OnceLock<(AccessMode, Arc<ReplicatorRegistry>)>,
}

impl<S> Watermarks<S>
where
    S: Store + 'static,
{
    pub(crate) fn new(db: Arc<db::DB<S>>, verifier: Verifier) -> Self {
        Self {
            db,
            verifier,
            access: OnceLock::new(),
        }
    }

    pub(crate) fn set_access(&self, mode: AccessMode, registry: Arc<ReplicatorRegistry>) {
        let _ = self.access.set((mode, registry));
    }

    pub(crate) fn registration(self: Arc<Self>) -> StreamRegistration {
        (PROTOCOL, self)
    }

    pub(crate) async fn prepare_document_sync(
        &self,
        transport: &PincTransport,
        collection_name: &str,
        doc_ids: Vec<String>,
        budget: Duration,
    ) -> Vec<String> {
        let Ok(Some(collection)) = self.db.get_collection(collection_name) else {
            return doc_ids;
        };
        let collection_id = collection.collection_id();
        if require_public_collection(&self.db, collection_id).is_err() {
            return doc_ids;
        }

        let start = web_time::Instant::now();
        let _ = p2p::rt::time::timeout(budget / 2, self.catch_up(transport, collection_id)).await;
        let db = self.db.clone();
        let collection_id = collection_id.to_owned();
        let Ok(pool) = db.pool_or_default() else {
            return doc_ids;
        };
        let mut remaining_ids = doc_ids.clone();
        let verifier = self.verifier.clone();
        let collection_name = collection_name.to_owned();
        let filter = async move {
            let task = pool
                .submit(workers::Target::LeastLoaded, move || async move {
                    require_public_collection(&db, &collection_id)?;
                    let store = CheckpointStore::new(db.as_ref(), verifier.as_ref());
                    if let Err(error) = store
                        .reconcile_requested_tombstones(&collection_name, &remaining_ids)
                        .await
                    {
                        tracing::debug!(%error, %collection_id, "certified tombstone reconciliation deferred");
                    }
                    db.retain_unretired_documents(&collection_id, &mut remaining_ids)
                        .await?;
                    Ok::<_, db::Error>(remaining_ids)
                })
                .await
                .ok()?;
            task.cancel_on_drop().await.ok()?.ok()
        };
        p2p::rt::time::timeout(budget.saturating_sub(start.elapsed()), filter)
            .await
            .ok()
            .flatten()
            .unwrap_or(doc_ids)
    }

    async fn catch_up(&self, transport: &PincTransport, collection_id: &str) {
        let Ok(peers) = transport.connected_peers().await else {
            return;
        };
        for peer in peers {
            let peer_id = peer.to_string();
            for _ in 0..8 {
                let result = p2p::rt::time::timeout(
                    Duration::from_millis(500),
                    self.pull(transport, &peer_id, collection_id),
                )
                .await;
                match result {
                    Ok(Ok(Some(_))) => continue,
                    Ok(Err(error)) => {
                        tracing::debug!(%peer, %error, "watermark catch-up unavailable");
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
                break;
            }
        }
    }

    pub(crate) async fn pull(
        &self,
        transport: &PincTransport,
        peer: &str,
        collection_id: &str,
    ) -> crate::Result<Option<u64>> {
        require_public_collection(&self.db, collection_id).map_err(map_db)?;
        let db = self.db.clone();
        let verifier = self.verifier.clone();
        let collection = collection_id.to_owned();
        let pool = db.pool_or_default().map_err(map_db)?;
        let after = pool
            .submit(workers::Target::LeastLoaded, move || async move {
                CheckpointStore::new(db.as_ref(), verifier.as_ref())
                    .collection_watermark_epoch(&collection)
                    .await
            })
            .await
            .map_err(map_worker)?
            .cancel_on_drop()
            .await
            .map_err(map_worker)?
            .map_err(map_db)?;
        let request = serde_json::to_vec(&Request {
            collection: collection_id.to_owned(),
            after,
        })
        .map_err(|error| crate::Error::invalid_input(error.to_string()))?;
        let (peer, addrs) = defra_pinc::parse_public_peer_addr(peer)
            .map_err(|error| crate::Error::invalid_input(error.to_string()))?;
        let response = p2p::rt::time::timeout(PROTOCOL.deadline, async {
            let (mut send, mut receive) = transport
                .open_stream(&peer, addrs, &PROTOCOL, request)
                .await?;
            send.finish().await?;
            receive.read_to_end(MAX_REPLY).await
        })
        .await
        .map_err(|_| crate::Error::transport("watermark exchange timed out"))?
        .map_err(|error| crate::Error::transport(error.to_string()))?;
        let mut encoded = response.as_slice();
        let checkpoint: Option<Checkpoint> = ciborium::from_reader(&mut encoded)
            .map_err(|error| crate::Error::transport(error.to_string()))?;
        if !encoded.is_empty() {
            return Err(crate::Error::transport("trailing watermark response bytes"));
        }
        let Some(checkpoint) = checkpoint else {
            return Ok(None);
        };
        let db = self.db.clone();
        let verifier = self.verifier.clone();
        let collection = collection_id.to_owned();
        let watermark = pool
            .submit(workers::Target::LeastLoaded, move || async move {
                require_public_collection(&db, &collection)?;
                CheckpointStore::new(db.as_ref(), verifier.as_ref())
                    .install_collection_watermark(&collection, &checkpoint)
                    .await
            })
            .await
            .map_err(map_worker)?
            .cancel_on_drop()
            .await
            .map_err(map_worker)?
            .map_err(map_db)?;
        if watermark.epoch <= after {
            return Err(crate::Error::transport("peer returned a stale watermark"));
        }
        Ok(Some(watermark.epoch))
    }
}

pub async fn pull_collection_watermark<S>(
    db: Arc<db::DB<S>>,
    verifier: Verifier,
    transport: &PincTransport,
    peer: &str,
    collection_id: &str,
) -> crate::Result<Option<u64>>
where
    S: Store + 'static,
{
    Watermarks::new(db, verifier)
        .pull(transport, peer, collection_id)
        .await
}

fn map_db(error: db::Error) -> crate::Error {
    crate::Error::transport(error.to_string())
}

fn map_worker(error: workers::Error) -> crate::Error {
    crate::Error::transport(error.to_string())
}

#[async_trait::async_trait]
impl<S> StreamHandler for Watermarks<S>
where
    S: Store + 'static,
{
    async fn handle(&self, stream: &mut InboundStream) {
        let request = stream.request.release();
        let Ok(request) = serde_json::from_slice::<Request>(&request) else {
            return;
        };
        let Some((mode, registry)) = self.access.get() else {
            return;
        };
        let peer = stream.peer.as_str();
        if !mode.is_open()
            && (!registry.is_replicator(&request.collection, peer)
                || registry.is_filtered_replicator(&request.collection, peer))
        {
            return;
        }
        let db = self.db.clone();
        let verifier = self.verifier.clone();
        let Ok(pool) = db.pool_or_default() else {
            return;
        };
        let task = pool
            .submit(workers::Target::LeastLoaded, move || async move {
                require_public_collection(&db, &request.collection)?;
                let store = CheckpointStore::new(db.as_ref(), verifier.as_ref());
                let epochs = store
                    .collection_watermark_epochs_after(&request.collection, request.after, 1)
                    .await?;
                let checkpoint = match epochs.first() {
                    Some(epoch) => {
                        store
                            .collection_watermark_at_epoch(&request.collection, *epoch)
                            .await?
                    }
                    None => None,
                };
                Ok::<_, db::Error>(checkpoint)
            })
            .await;
        let Ok(task) = task else { return };
        let Ok(Ok(checkpoint)) = task.cancel_on_drop().await else {
            return;
        };
        let mut response = Vec::new();
        if ciborium::into_writer(&checkpoint, &mut response).is_ok()
            && response.len() <= MAX_REPLY
            && stream.send.write_vec(response).await.is_ok()
        {
            let _ = stream.send.finish().await;
        }
    }
}

fn require_public_collection<S>(db: &db::DB<S>, collection_id: &str) -> db::Result<()>
where
    S: Store,
{
    let collection = db
        .find_collection_by_id(collection_id)?
        .ok_or_else(|| db::Error::CollectionNotFound(collection_id.to_owned()))?;
    if db
        .effective_policy_for_version(collection.schema())?
        .is_some()
        || collection.schema().policy_cid.is_some()
    {
        return Err(db::Error::Other(
            "watermark exchange requires a public collection".into(),
        ));
    }
    Ok(())
}
