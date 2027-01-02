use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use blockstore::{Blockstore, DynBlockstore};
use p2p::transport::PeerId;
use p2p::{DynTransport, P2PTransport};
use rapidhash::{HashSetExt, RapidHashSet};

use crate::{P2PError, P2PResult};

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
#[derive(Clone)]
pub struct DbTransportVersionSyncer {
    blockstore: Arc<DynBlockstore>,
    merge_handler: Arc<db::merge::DbMergeHandler>,
    db: Arc<db::DB>,
    transport: DynTransport,
}

/// Asks `peers` for `cid` through `transport`, on the network edge.
async fn request_block(
    network: &p2p::network::Network,
    transport: &DynTransport,
    cid: cid::Cid,
    peers: &[PeerId],
) -> p2p::Result<p2p::QueryId> {
    let (transport, peers) = (transport.clone(), peers.to_vec());
    network
        .hand_off(move || async move { transport.sync_blocks(cid, peers, vec![cid]).await })
        .await
        .unwrap_or_else(|| Err(p2p::Error::Transport("the network is shutting down".into())))
}

impl DbTransportVersionSyncer {
    pub fn new<B>(
        blockstore: Arc<B>,
        merge_handler: Arc<db::merge::DbMergeHandler>,
        db: Arc<db::DB>,
        transport: DynTransport,
    ) -> Self
    where
        B: Blockstore + 'static,
    {
        Self {
            blockstore: DynBlockstore::into_dyn_arc(blockstore),
            merge_handler,
            db,
            transport,
        }
    }

    pub fn new_arc<B>(
        blockstore: Arc<B>,
        merge_handler: Arc<db::merge::DbMergeHandler>,
        db: Arc<db::DB>,
        transport: DynTransport,
    ) -> Arc<dyn TransportVersionSyncer>
    where
        B: Blockstore + 'static,
    {
        Arc::new(Self::new(blockstore, merge_handler, db, transport))
    }
}

async fn fetch_block(
    target_cid: cid::Cid,
    blockstore: &dyn Blockstore,
    network: &p2p::network::Network,
    transport: &DynTransport,
    peers: &[PeerId],
    timeout_secs: u64,
) -> P2PResult<bytes::Bytes> {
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

async fn sync_lens(
    transform_cid: &cid::Cid,
    blockstore: &dyn Blockstore,
    transport: &DynTransport,
    db: &Arc<db::DB>,
    connected_peers: &[PeerId],
) -> P2PResult<()> {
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

/// Reads the scope of a received view definition once its lens is local, so
/// each lens module's `shared_state` declaration is read on receipt as at
/// `AddView` (`defra.view.grouping.lens_scope`). The definition is already
/// merged: a lens it cannot read is reported, not refused.
async fn read_received_view_scope(
    db: &db::DB,
    version_cid: cid::Cid,
    payload: &defra_core::block_delta::CollectionDefinitionDeltaPayload,
) {
    let Some(select) = &payload.query_select else {
        return;
    };
    let name = payload
        .name
        .clone()
        .unwrap_or_else(|| version_cid.to_string());
    let query = match serde_json::from_slice::<serde_json::Value>(select) {
        Ok(query) => query,
        Err(error) => {
            tracing::warn!(view = %name, error = %error, "received view query is not JSON");
            return;
        }
    };
    let transform = payload.query_transform.map(|cid| cid.to_string());
    if let Err(error) = db
        .read_received_view_scope(&name, &query, transform.as_deref())
        .await
    {
        tracing::warn!(view = %name, error = %error, "received view scope could not be read");
    }
}

#[async_trait]
impl TransportVersionSyncer for DbTransportVersionSyncer {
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

/// One step of syncing a definition: fetch its blocks, or merge them once
/// the definitions of the types it embeds are merged.
enum SyncStep {
    Fetch {
        cid: cid::Cid,
        embedded: bool,
    },
    Merge {
        cid: cid::Cid,
        embedded: bool,
        data: bytes::Bytes,
    },
}

/// A definition whose blocks are local: its own block's bytes, and the
/// collection IDs of the types its view output embeds.
struct FetchedDefinition {
    transforms: RapidHashSet<cid::Cid>,
    data: bytes::Bytes,
    embedded_types: Vec<cid::Cid>,
}

/// The collection a field of a view's output embeds, when the field is a
/// relation: a type of the view's own SDL, whose first version's CID is its
/// collection ID.
fn embedded_type(block: &defra_core::Block) -> Option<cid::Cid> {
    let defra_core::block::CrdtDelta::FieldDefinition(field) = &block.delta else {
        return None;
    };
    cid::Cid::try_from(field.collection_id.as_deref()?).ok()
}

/// Whether `data` is a view's definition block.
fn is_view_definition(data: &[u8]) -> bool {
    defra_core::Block::from_dag_cbor(data).is_ok_and(|block| {
        matches!(
            &block.delta,
            defra_core::CrdtDelta::CollectionDefinition(payload) if payload.query_select.is_some()
        )
    })
}

impl DbTransportVersionSyncer {
    async fn sync(&self, version_ids: Vec<String>, connected_peers: Vec<PeerId>) -> P2PResult<()> {
        let network = self
            .db
            .network()
            .map_err(|error| P2PError::internal(error.to_string()))?;
        // A version whose transform cannot be fetched is not merged, and the
        // call fails once it has tried the others: one missing transform does
        // not hold back versions that do not name it.
        let mut lens_failure = None;
        for version_id_str in &version_ids {
            let version_cid = cid::Cid::try_from(version_id_str.as_str())
                .map_err(|error| P2PError::invalid_input(format!("invalid cid: {error}")))?;
            if let Err(error) = self
                .sync_definition(&network, version_cid, &connected_peers)
                .await
            {
                tracing::warn!(cid = %version_cid, error = %error, "collection version sync failed");
                lens_failure.get_or_insert(error);
            }
        }

        match lens_failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Syncs the definition `version_cid` names. A view's output types come
    /// with it: the definition of each type a field of the view embeds is
    /// synced first, by its collection ID, and held embedded only, so a node
    /// holding none of the view's sources resolves the view's whole output
    /// (`defra.view.sync.view_only.embedded_types`).
    async fn sync_definition(
        &self,
        network: &p2p::network::Network,
        version_cid: cid::Cid,
        connected_peers: &[PeerId],
    ) -> P2PResult<()> {
        let mut steps = vec![SyncStep::Fetch {
            cid: version_cid,
            embedded: false,
        }];
        let mut seen: RapidHashSet<cid::Cid> = RapidHashSet::new();
        while let Some(step) = steps.pop() {
            match step {
                SyncStep::Fetch { cid, embedded } => {
                    if !seen.insert(cid) {
                        continue;
                    }
                    let Some(fetched) = self
                        .fetch_definition(network, cid, embedded, connected_peers)
                        .await
                    else {
                        continue;
                    };
                    for transform in fetched.transforms {
                        sync_lens(
                            &transform,
                            self.blockstore.inner().as_ref(),
                            &self.transport,
                            &self.db,
                            connected_peers,
                        )
                        .await?;
                    }
                    steps.push(SyncStep::Merge {
                        cid,
                        embedded,
                        data: fetched.data,
                    });
                    steps.extend(
                        fetched
                            .embedded_types
                            .into_iter()
                            .map(|cid| SyncStep::Fetch {
                                cid,
                                embedded: true,
                            }),
                    );
                }
                SyncStep::Merge {
                    cid,
                    embedded,
                    data,
                } => self.merge_definition(cid, &data, embedded).await?,
            }
        }
        Ok(())
    }

    /// Fetches the definition block `version_cid` names and every block it
    /// reaches: its fields and earlier versions. `None` when the block
    /// cannot be fetched. `embedded` says it is a type a view embeds.
    async fn fetch_definition(
        &self,
        network: &p2p::network::Network,
        version_cid: cid::Cid,
        embedded: bool,
        connected_peers: &[PeerId],
    ) -> Option<FetchedDefinition> {
        if let Err(error) =
            request_block(network, &self.transport, version_cid, connected_peers).await
        {
            tracing::warn!(cid = %version_cid, error = %error, "block sync failed");
            return None;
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
            return None;
        }

        let block_data = match self.blockstore.get(&version_cid).await {
            Ok(Some(data)) => data,
            Ok(None) => {
                tracing::warn!(cid = %version_cid, "block not found after fetch");
                return None;
            }
            Err(error) => {
                tracing::warn!(cid = %version_cid, error = %error, "failed to read block");
                return None;
            }
        };

        let linked_cids = match defra_core::Block::from_dag_cbor(&block_data) {
            Ok(block) => block.all_links(),
            Err(error) => {
                tracing::warn!(cid = %version_cid, error = %error, "failed to decode block");
                Vec::new()
            }
        };
        // Every version of a view is a view, so each relation field its
        // history reaches is an output type the view embeds, as is each one
        // an embedded type's fields reach.
        let embeds_types = embedded || is_view_definition(&block_data);
        let mut embedded_types = Vec::new();
        let mut transforms = RapidHashSet::new();
        if let Ok(block) = defra_core::Block::from_dag_cbor(&block_data) {
            if let defra_core::CrdtDelta::CollectionDefinition(payload) = block.delta {
                transforms.extend(payload.query_transform);
            }
        }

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
                    request_block(network, &self.transport, link_cid, connected_peers).await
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
                    match &link_block.delta {
                        defra_core::CrdtDelta::FieldDefinition(_) => {
                            if let Some(cid) =
                                link_block.get_link_by_name(defra_core::block::FUNCTION_LINK_NAME)
                            {
                                transforms.insert(cid.to_owned());
                            }
                        }
                        defra_core::CrdtDelta::CollectionDefinition(payload) => {
                            transforms.extend(payload.query_transform)
                        }
                        _ => {}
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
                    embedded_types.extend(
                        embedded_type(&link_block)
                            .filter(|target| embeds_types && *target != version_cid),
                    );
                }
            }
        }

        Some(FetchedDefinition {
            transforms,
            data: block_data,
            embedded_types,
        })
    }

    /// Registers the fetched definition `version_cid` names, its earlier
    /// versions first, and a view's lens.
    async fn merge_definition(
        &self,
        version_cid: cid::Cid,
        block_data: &[u8],
        embedded: bool,
    ) -> P2PResult<()> {
        crate::schema_history::merge_schema_history(
            version_cid,
            self.blockstore.inner().as_ref(),
            self.merge_handler.as_ref(),
            embedded,
        )
        .await?;

        // An embedded type carries its view's query and lens; the view's own
        // definition syncs the lens and reads the scope.
        if embedded {
            return Ok(());
        }
        if let Ok(block) = defra_core::Block::from_dag_cbor(block_data) {
            if let defra_core::CrdtDelta::CollectionDefinition(ref payload) = block.delta {
                read_received_view_scope(&self.db, version_cid, payload).await;
            }
        }
        Ok(())
    }
}
