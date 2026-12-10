use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use blockstore::Blockstore;
use p2p::sync::{BLOCK_SYNC_COMPLETION_GRACE, MAX_DEADLINE_AHEAD};
use p2p::transport::PeerId;
use p2p::P2PTransport;
use rapidhash::{HashSetExt, RapidHashSet};

use crate::{P2PError, P2PErrorExt as _, P2PResult};

const BLOCK_SYNC_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// The wait for a block pinc accepted: its block-sync timeout, which starts
/// once the request is written, plus [`BLOCK_SYNC_COMPLETION_GRACE`], the time
/// the accepted blocks take to land. Any wait the clock holds is placed
/// exactly; one it cannot hold leaves the deadline [`MAX_DEADLINE_AHEAD`] out
/// instead of panicking.
fn block_wait_deadline(now: web_time::Instant, timeout: std::time::Duration) -> web_time::Instant {
    let wait = timeout.saturating_add(BLOCK_SYNC_COMPLETION_GRACE);
    now.checked_add(wait)
        .or_else(|| now.checked_add(MAX_DEADLINE_AHEAD))
        .unwrap_or(now)
}

fn block_poll_interval(deadline: web_time::Instant) -> std::time::Duration {
    deadline
        .saturating_duration_since(web_time::Instant::now())
        .min(BLOCK_SYNC_POLL_INTERVAL)
}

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
    block_sync_timeout: std::time::Duration,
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
            block_sync_timeout: self.block_sync_timeout,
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
        block_sync_timeout: std::time::Duration,
    ) -> Self {
        Self {
            blockstore,
            merge_handler,
            db,
            transport,
            block_sync_timeout,
        }
    }

    pub fn new_arc(
        blockstore: Arc<B>,
        merge_handler: Arc<db::merge::DbMergeHandler<S, B>>,
        db: Arc<db::DB<S>>,
        transport: T,
        block_sync_timeout: std::time::Duration,
    ) -> Arc<dyn TransportVersionSyncer> {
        Arc::new(Self::new(
            blockstore,
            merge_handler,
            db,
            transport,
            block_sync_timeout,
        ))
    }
}

async fn fetch_block<B, T>(
    target_cid: cid::Cid,
    blockstore: &Arc<B>,
    network: &p2p::network::Network,
    transport: &T,
    peers: &[PeerId],
    timeout: std::time::Duration,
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
    // The wait starts once the request is handed to pinc, so the hand-off is
    // not taken out of the time the blocks have to land.
    let deadline = block_wait_deadline(web_time::Instant::now(), timeout);

    loop {
        if let Ok(Some(data)) = blockstore.get(&target_cid).await {
            return Ok(data);
        }
        if web_time::Instant::now() >= deadline {
            break;
        }
        network.sleep(block_poll_interval(deadline)).await;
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
    block_sync_timeout: std::time::Duration,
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
        block_sync_timeout,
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
            block_sync_timeout,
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
            block_sync_timeout,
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
                        block_sync_timeout,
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
        for version_id_str in &version_ids {
            let version_cid = cid::Cid::try_from(version_id_str.as_str())
                .map_err(|error| P2PError::invalid_input(format!("invalid cid: {error}")))?;

            if let Err(error) =
                request_block(&network, &self.transport, version_cid, &connected_peers).await
            {
                tracing::warn!(cid = %version_cid, error = %error, "block sync failed");
                continue;
            }
            // The wait starts once the request is handed to pinc, so the
            // hand-off is not taken out of the time the blocks have to land.
            let deadline = block_wait_deadline(web_time::Instant::now(), self.block_sync_timeout);

            let mut block_found = false;
            loop {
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
                    Ok(false) if web_time::Instant::now() >= deadline => break,
                    Ok(false) => network.sleep(block_poll_interval(deadline)).await,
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
                    // The wait starts once the request is handed to pinc, so
                    // the hand-off is not taken out of the block's time.
                    let deadline =
                        block_wait_deadline(web_time::Instant::now(), self.block_sync_timeout);

                    let mut link_found = false;
                    loop {
                        match self.blockstore.get(&link_cid).await {
                            Ok(Some(_)) => {
                                link_found = true;
                                break;
                            }
                            Ok(None) if web_time::Instant::now() >= deadline => break,
                            Ok(None) => network.sleep(block_poll_interval(deadline)).await,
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

            crate::schema_history::merge_schema_history(
                version_cid,
                self.blockstore.as_ref(),
                self.merge_handler.as_ref(),
            )
            .await?;

            if let Ok(block) = defra_core::Block::from_dag_cbor(&block_data) {
                if let defra_core::CrdtDelta::CollectionDefinition(ref payload) = block.delta {
                    if let Some(ref transform_cid) = payload.query_transform {
                        if let Err(error) = sync_lens(
                            transform_cid,
                            &self.blockstore,
                            &self.transport,
                            &self.db,
                            &connected_peers,
                            self.block_sync_timeout,
                        )
                        .await
                        {
                            tracing::warn!(error = %error, "lens sync failed");
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wait placed from a timeout past the clock's range must not panic and
    /// must stay far in the future, so normal timeouts keep working next to it.
    #[test]
    fn an_unrepresentable_timeout_places_a_deadline_the_clock_holds() {
        let now = web_time::Instant::now();
        for timeout in [
            BLOCK_SYNC_COMPLETION_GRACE,
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(300),
            std::time::Duration::MAX,
        ] {
            let deadline = block_wait_deadline(now, timeout);
            assert!(deadline > now, "{timeout:?}");
            assert!(
                deadline <= now + MAX_DEADLINE_AHEAD,
                "{timeout:?} placed a deadline past the representable range"
            );
        }
        assert!(block_wait_deadline(now, std::time::Duration::MAX) > now + MAX_DEADLINE_AHEAD / 2);
        // A wait the clock holds is placed in full: the fallback is not a cap,
        // so a timeout far past thirty years still gets its full grace.
        let forty_years = std::time::Duration::from_secs(86_400 * 365 * 40);
        assert_eq!(
            block_wait_deadline(now, forty_years),
            now.checked_add(forty_years + BLOCK_SYNC_COMPLETION_GRACE)
                .expect("forty years is representable")
        );
        assert_eq!(
            block_wait_deadline(now, std::time::Duration::from_secs(30)),
            now.checked_add(std::time::Duration::from_secs(35))
                .expect("35 seconds is representable")
        );
    }
}
