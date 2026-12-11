use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use blockstore::Blockstore;
use p2p::transport::PeerId;
use p2p::P2PTransport;
use rapidhash::{HashSetExt, RapidHashSet};

use crate::{P2PError, P2PErrorExt as _, P2PResult};

/// Trait for syncing collection versions via a generic transport.
#[async_trait]
pub trait TransportVersionSyncer: defra_core::thread_bounds::MaybeSendSync {
    async fn sync_versions(
        &self,
        version_ids: Vec<String>,
        connected_peers: Vec<PeerId>,
    ) -> P2PResult<()>;
}

/// Database-backed version syncer that fetches schema blocks via transport.
///
/// A sync is storage work (block reads, merges, lens registrations): it runs
/// on the database's worker pool, its requests to peers and its waits on the
/// node's network edge (`db::DB::network`).
pub struct DbTransportVersionSyncer<S, B, T>
where
    S: storage::corekv::Store,
    B: Blockstore,
    T: P2PTransport,
{
    blockstore: Arc<B>,
    merge_handler: Arc<db::merge::DbMergeHandler<S, B>>,
    db: Arc<db::DB<S>>,
    transport: T,
}

impl<S, B, T> Clone for DbTransportVersionSyncer<S, B, T>
where
    S: storage::corekv::Store,
    B: Blockstore,
    T: P2PTransport,
{
    fn clone(&self) -> Self {
        Self {
            blockstore: Arc::clone(&self.blockstore),
            merge_handler: Arc::clone(&self.merge_handler),
            db: Arc::clone(&self.db),
            transport: self.transport.clone(),
        }
    }
}

/// Asks `peers` for `cid` through `transport`, on the network edge.
async fn request_block<T>(
    network: &p2p::network::Network,
    transport: &T,
    cid: cid::Cid,
    peers: &[PeerId],
) -> p2p::Result<p2p::QueryId>
where
    T: P2PTransport,
{
    let (transport, peers) = (transport.clone(), peers.to_vec());
    network
        .hand_off(move || async move { transport.sync_blocks(cid, peers, vec![cid]).await })
        .await
        .unwrap_or_else(|| Err(p2p::Error::Transport("the network is shutting down".into())))
}

impl<S, B, T> DbTransportVersionSyncer<S, B, T>
where
    S: storage::corekv::Store + 'static,
    B: Blockstore + 'static,
    T: P2PTransport,
{
    pub fn new(
        blockstore: Arc<B>,
        merge_handler: Arc<db::merge::DbMergeHandler<S, B>>,
        db: Arc<db::DB<S>>,
        transport: T,
    ) -> Self {
        Self {
            blockstore,
            merge_handler,
            db,
            transport,
        }
    }

    pub fn new_arc(
        blockstore: Arc<B>,
        merge_handler: Arc<db::merge::DbMergeHandler<S, B>>,
        db: Arc<db::DB<S>>,
        transport: T,
    ) -> Arc<dyn TransportVersionSyncer> {
        Arc::new(Self::new(blockstore, merge_handler, db, transport))
    }
}

async fn fetch_block<B, T>(
    target_cid: cid::Cid,
    blockstore: &Arc<B>,
    network: &p2p::network::Network,
    transport: &T,
    peers: &[PeerId],
    timeout_secs: u64,
) -> P2PResult<bytes::Bytes>
where
    B: Blockstore,
    T: P2PTransport,
{
    if let Ok(Some(data)) = blockstore.get(&target_cid).await {
        return Ok(data);
    }

    request_block(network, transport, target_cid, peers)
        .await
        .map_err(|error| P2PError::transport(format!("block sync for {target_cid}: {error}")))?;

    let timeout = std::time::Duration::from_secs(timeout_secs);
    let start = web_time::Instant::now();
    while start.elapsed() < timeout {
        if let Ok(Some(data)) = blockstore.get(&target_cid).await {
            return Ok(data);
        }
        network.sleep(std::time::Duration::from_millis(100)).await;
    }

    Err(P2PError::transport(format!(
        "timeout fetching block {target_cid}"
    )))
}

async fn sync_lens<S, B, T>(
    transform_cid: &cid::Cid,
    blockstore: &Arc<B>,
    transport: &T,
    db: &Arc<db::DB<S>>,
    connected_peers: &[PeerId],
) -> P2PResult<()>
where
    S: storage::corekv::Store + 'static,
    B: Blockstore,
    T: P2PTransport,
{
    use defra_core::{LensConfigBlock, LensModuleBlock, LensWasmBlock};

    let network = db
        .network()
        .map_err(|error| P2PError::internal(error.to_string()))?;

    let config_data = fetch_block(
        *transform_cid,
        blockstore,
        &network,
        transport,
        connected_peers,
        10,
    )
    .await?;
    let config_block: LensConfigBlock = serde_ipld_dagcbor::from_slice(&config_data)
        .map_err(|error| P2PError::internal(format!("decode config block: {error}")))?;

    let mut lens_modules = Vec::new();
    for module_cid in &config_block.modules {
        let module_data = fetch_block(
            *module_cid,
            blockstore,
            &network,
            transport,
            connected_peers,
            10,
        )
        .await?;
        let module_block: LensModuleBlock =
            serde_ipld_dagcbor::from_slice(&module_data).map_err(|error| {
                P2PError::internal(format!("decode module block {module_cid}: {error}"))
            })?;

        let lens_data = fetch_block(
            module_block.lens,
            blockstore,
            &network,
            transport,
            connected_peers,
            10,
        )
        .await?;
        let wasm_block: LensWasmBlock =
            serde_ipld_dagcbor::from_slice(&lens_data).map_err(|error| {
                P2PError::internal(format!("decode lens block {}: {error}", module_block.lens))
            })?;

        let wasm_bytes = match &wasm_block {
            LensWasmBlock::Direct { wasm_bytes } => wasm_bytes.clone(),
            LensWasmBlock::Chunked { chunks } => {
                let mut all_bytes = Vec::new();
                for chunk_cid in chunks {
                    let chunk_data = fetch_block(
                        *chunk_cid,
                        blockstore,
                        &network,
                        transport,
                        connected_peers,
                        10,
                    )
                    .await?;
                    let decoded: serde_bytes::ByteBuf = serde_ipld_dagcbor::from_slice(&chunk_data)
                        .map_err(|error| {
                            P2PError::internal(format!("decode WASM chunk {chunk_cid}: {error}"))
                        })?;
                    all_bytes.extend_from_slice(&decoded);
                }
                all_bytes
            }
            _ => Vec::new(),
        };

        let mut lens_module = lens::LensModule::from_bytes(wasm_bytes);
        lens_module.inverse = module_block.inverse;
        if !module_block.arguments.is_empty() {
            let args_map: serde_json::Map<String, serde_json::Value> = module_block
                .arguments
                .iter()
                .map(|entry| {
                    (
                        entry.key.clone(),
                        defra_core::decode_lens_argument(&entry.value),
                    )
                })
                .collect();
            lens_module.arguments = Some(serde_json::Value::Object(args_map));
        }
        lens_modules.push(lens_module);
    }

    let config = lens::LensConfig {
        source_collection_version_id: String::new(),
        destination_collection_version_id: String::new(),
        lenses: lens_modules,
    };

    let transform_id = lens::TransformId::new(transform_cid.to_string());
    db.commit_synced_lens(transform_id, config)
        .await
        .map_err(|error| P2PError::internal(format!("register lens: {error}")))?;

    Ok(())
}

#[async_trait]
impl<S, B, T> TransportVersionSyncer for DbTransportVersionSyncer<S, B, T>
where
    S: storage::corekv::Store + 'static,
    B: Blockstore + 'static,
    T: P2PTransport,
{
    async fn sync_versions(
        &self,
        version_ids: Vec<String>,
        connected_peers: Vec<PeerId>,
    ) -> P2PResult<()> {
        let syncer = self.clone();
        let target = workers::Target::LeastLoaded;
        workers::run_on(self.db.pool(), target, move || async move {
            syncer.sync(version_ids, connected_peers).await
        })
        .await
        .map_err(|error| P2PError::internal(error.report("version sync")))?
    }
}

impl<S, B, T> DbTransportVersionSyncer<S, B, T>
where
    S: storage::corekv::Store + 'static,
    B: Blockstore + 'static,
    T: P2PTransport,
{
    async fn sync(&self, version_ids: Vec<String>, connected_peers: Vec<PeerId>) -> P2PResult<()> {
        let network = self
            .db
            .network()
            .map_err(|error| P2PError::internal(error.to_string()))?;
        // A version whose transform cannot be fetched is not merged, and the
        // call fails once it has tried the others: one missing transform does
        // not hold back versions that do not name it.
        let mut lens_failure = None;
        'versions: for version_id_str in &version_ids {
            let version_cid = cid::Cid::try_from(version_id_str.as_str())
                .map_err(|error| P2PError::invalid_input(format!("invalid cid: {error}")))?;

            if let Err(error) =
                request_block(&network, &self.transport, version_cid, &connected_peers).await
            {
                tracing::warn!(cid = %version_cid, error = %error, "block sync failed");
                continue;
            }

            let timeout = std::time::Duration::from_secs(30);
            let start = web_time::Instant::now();
            let mut block_found = false;
            while start.elapsed() < timeout {
                let txn = match self.db.new_txn(true).await {
                    Ok(txn) => txn,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to create txn");
                        break;
                    }
                };
                let blockstore = match txn.blockstore() {
                    Ok(blockstore) => blockstore,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to get blockstore");
                        break;
                    }
                };

                match blockstore.has(&version_cid.to_bytes()).await {
                    Ok(true) => {
                        block_found = true;
                        break;
                    }
                    Ok(false) => network.sleep(std::time::Duration::from_millis(100)).await,
                    Err(error) => {
                        tracing::warn!(error = %error, "blockstore check failed");
                        break;
                    }
                }
            }

            if !block_found {
                tracing::warn!(cid = %version_cid, "timeout waiting for block");
                continue;
            }

            let block_data = match self.blockstore.get(&version_cid).await {
                Ok(Some(data)) => data,
                Ok(None) => {
                    tracing::warn!(cid = %version_cid, "block not found after fetch");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(cid = %version_cid, error = %error, "failed to read block");
                    continue;
                }
            };

            let linked_cids = match defra_core::Block::from_dag_cbor(&block_data) {
                Ok(block) => block.all_links(),
                Err(error) => {
                    tracing::warn!(cid = %version_cid, error = %error, "failed to decode block");
                    Vec::new()
                }
            };

            let mut fetch_queue: VecDeque<cid::Cid> = linked_cids.into_iter().collect();
            let mut fetched: RapidHashSet<String> = RapidHashSet::new();
            let mut lens_transforms: RapidHashSet<String> = RapidHashSet::new();
            fetched.insert(version_cid.to_string());
            while let Some(link_cid) = fetch_queue.pop_front() {
                if fetched.contains(&link_cid.to_string()) {
                    continue;
                }
                fetched.insert(link_cid.to_string());

                let already_present = match self.blockstore.get(&link_cid).await {
                    Ok(Some(_)) => true,
                    Ok(None) => false,
                    Err(error) => {
                        tracing::warn!(cid = %link_cid, error = %error, "error checking link");
                        continue;
                    }
                };

                if !already_present {
                    if let Err(error) =
                        request_block(&network, &self.transport, link_cid, &connected_peers).await
                    {
                        tracing::warn!(cid = %link_cid, error = %error, "block sync failed for link");
                        continue;
                    }

                    let link_timeout = std::time::Duration::from_secs(10);
                    let link_start = web_time::Instant::now();
                    let mut link_found = false;
                    while link_start.elapsed() < link_timeout {
                        match self.blockstore.get(&link_cid).await {
                            Ok(Some(_)) => {
                                link_found = true;
                                break;
                            }
                            Ok(None) => {
                                network.sleep(std::time::Duration::from_millis(100)).await;
                            }
                            Err(error) => {
                                tracing::warn!(cid = %link_cid, error = %error, "error waiting for link");
                                break;
                            }
                        }
                    }
                    if !link_found {
                        tracing::warn!(cid = %link_cid, "timeout waiting for linked block");
                        continue;
                    }
                }

                if let Ok(Some(link_data)) = self.blockstore.get(&link_cid).await {
                    if let Ok(link_block) = defra_core::Block::from_dag_cbor(&link_data) {
                        if matches!(
                            &link_block.delta,
                            defra_core::block::CrdtDelta::FieldDefinition(_)
                        ) {
                            if let Some(transform_cid) =
                                link_block.get_link_by_name(defra_core::block::FUNCTION_LINK_NAME)
                            {
                                lens_transforms.insert(transform_cid.to_string());
                            }
                        }
                        // A predecessor a patch builds on carries its own
                        // query transform, which the head need not repeat: it
                        // is synced and registered before the merge, like the
                        // root's, so a version whose lens cannot be synced is
                        // never stored.
                        if let defra_core::CrdtDelta::CollectionDefinition(ref payload) =
                            link_block.delta
                        {
                            if let Some(ref transform_cid) = payload.query_transform {
                                lens_transforms.insert(transform_cid.to_string());
                            }
                        }
                        if matches!(
                            &link_block.delta,
                            defra_core::block::CrdtDelta::CollectionDefinition(_)
                        ) {
                            for sub_cid in link_block.all_links() {
                                if !fetched.contains(&sub_cid.to_string()) {
                                    fetch_queue.push_back(sub_cid);
                                }
                            }
                        }
                    }
                }
            }

            if let Ok(block) = defra_core::Block::from_dag_cbor(&block_data) {
                if let defra_core::CrdtDelta::CollectionDefinition(ref payload) = block.delta {
                    if let Some(ref transform_cid) = payload.query_transform {
                        lens_transforms.insert(transform_cid.to_string());
                    }
                }
            }
            for transform in lens_transforms {
                let Ok(transform_cid) = cid::Cid::try_from(transform.as_str()) else {
                    continue;
                };
                if let Err(error) = sync_lens(
                    &transform_cid,
                    &self.blockstore,
                    &self.transport,
                    &self.db,
                    &connected_peers,
                )
                .await
                {
                    tracing::warn!(
                        cid = %version_cid,
                        transform = %transform_cid,
                        error = %error,
                        "collection version not merged: its lens could not be synced"
                    );
                    lens_failure.get_or_insert(error);
                    continue 'versions;
                }
            }

            crate::schema_history::merge_schema_history(
                version_cid,
                self.blockstore.as_ref(),
                self.merge_handler.as_ref(),
            )
            .await?;
        }

        match lens_failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
