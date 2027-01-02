//! DocSync request and reply handling.

use std::sync::Arc;

use async_trait::async_trait;
use blockstore::Blockstore;
use cid::Cid;
use futures::future::join_all;

use super::super::authorizer::AccessAuthorizer;
use super::super::dag_context::{block_context_from_data, DagFetchContext};
use super::super::SyncCoordinator;
use crate::access::ReplyBudget;
use crate::error::{Error, Result, DOC_SYNC_FAILED_MESSAGE};
use crate::message::{DocSyncItem, DocSyncReply, DocSyncRequest, MAX_DOC_IDS};
use crate::signing::sign_with_transport;
use crate::sync::doc_sync_continuation::DocSyncExpectation;
use crate::sync::doc_sync_ids::{
    check_doc_id_limit, page_with_followers, snapshot, with_followers, DocIdPage, FollowerError,
};
use crate::sync::head_provider::DocumentHeadProvider;
use crate::transport::{DynResponseToken, P2PTransport, PeerId};

/// The documents one peer may be told about.
///
/// A document the peer-read gate refuses reads here exactly as one this node
/// never held, so paging, cursors and the snapshot are the same for both.
struct PeerReadHeads<'a> {
    coordinator: &'a SyncCoordinator,
    peer_id: String,
    inner: Arc<dyn DocumentHeadProvider>,
    budget: ReplyBudget,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentHeadProvider for PeerReadHeads<'_> {
    async fn get_document_heads(&self, doc_id: &str) -> Result<Vec<Cid>> {
        let heads = self.inner.get_document_heads(doc_id).await?;
        if !self
            .coordinator
            .may_serve_doc(&self.peer_id, doc_id, &heads, &self.budget)
            .await
        {
            tracing::debug!(
                peer_id = %self.peer_id,
                doc_id = %doc_id,
                "DocSync: hiding a document the peer-read validator refuses"
            );
            return Ok(Vec::new());
        }
        Ok(heads)
    }

    async fn get_collection_heads(&self, collection_id: &str) -> Result<Vec<Cid>> {
        self.inner.get_collection_heads(collection_id).await
    }

    async fn get_document_json(
        &self,
        collection_id: &str,
        doc_id: &str,
    ) -> Result<Option<serde_json::Value>> {
        self.inner.get_document_json(collection_id, doc_id).await
    }

    async fn collection_id_for_version(&self, version_id: &str) -> Result<Option<String>> {
        self.inner.collection_id_for_version(version_id).await
    }

    async fn following_doc_ids(&self, doc_id: &str) -> Result<Vec<String>> {
        if self.coordinator.peer_read.is_none() {
            return self.inner.following_doc_ids(doc_id).await;
        }
        let heads = match self.inner.get_document_heads(doc_id).await {
            Ok(heads) => heads,
            Err(error) => {
                tracing::debug!(
                    peer_id = %self.peer_id,
                    %doc_id,
                    %error,
                    "DocSync: listing no followers of a document whose heads could not be read"
                );
                return Ok(Vec::new());
            }
        };
        if !self
            .coordinator
            .may_serve_doc(&self.peer_id, doc_id, &heads, &self.budget)
            .await
        {
            // A parent that is not served lists no followers, so nothing is cut short.
            return Ok(Vec::new());
        }
        let followers = self.inner.following_doc_ids(doc_id).await?;
        let mut served = Vec::with_capacity(followers.len());
        let mut refused = false;
        for follower in followers {
            let heads = match self.inner.get_document_heads(&follower).await {
                Ok(heads) => heads,
                Err(error) => {
                    tracing::debug!(
                        peer_id = %self.peer_id,
                        doc_id = %follower,
                        %error,
                        "DocSync: leaving out a follower whose heads could not be read"
                    );
                    continue;
                }
            };
            if self
                .coordinator
                .may_serve_doc(&self.peer_id, &follower, &heads, &self.budget)
                .await
            {
                served.push(follower);
            } else {
                refused = true;
                tracing::debug!(
                    peer_id = %self.peer_id,
                    doc_id = %follower,
                    "DocSync: hiding a follower the peer-read validator refuses"
                );
            }
        }
        if refused && self.budget.is_spent() {
            return Err(spent_followers());
        }
        Ok(served)
    }
}

/// A reply whose time to judge followers ran out cannot list them, so it fails
/// rather than send a partial list.
fn spent_followers() -> Error {
    Error::Transport("the reply's time to judge followers is used up".into())
}

impl SyncCoordinator {
    async fn send_doc_sync_reply(
        &self,
        peer_id: &PeerId,
        token: Option<DynResponseToken>,
        mut reply: DocSyncReply,
    ) -> Result<()> {
        sign_with_transport(&self.runtime.transport, &mut reply)?;

        let send_result = match token {
            Some(token) => {
                self.runtime
                    .transport
                    .send_doc_sync_response_token(token, reply)
                    .await
            }
            None => Err(crate::transport::no_reply_stream("doc sync")),
        };

        if let Err(e) = send_result {
            tracing::warn!(
                peer_id = %peer_id,
                error = %e,
                "Failed to send DocSync response"
            );
        } else {
            tracing::debug!(peer_id = %peer_id, "Sent DocSync response");
        }

        Ok(())
    }

    async fn filter_authorized_doc_heads(
        &self,
        peer_id: &PeerId,
        doc_id: &str,
        heads: Vec<Cid>,
    ) -> Vec<Cid> {
        if self.access.access_mode.is_open() {
            return heads;
        }

        let mut authorized = Vec::with_capacity(heads.len());
        for cid in heads {
            let block_data = match self.manager.blockstore().get(&cid).await {
                Ok(Some(data)) => data,
                Ok(None) => {
                    tracing::debug!(
                        peer_id = %peer_id,
                        doc_id = %doc_id,
                        cid = %cid,
                        "Skipping DocSync head with missing local block during access check"
                    );
                    continue;
                }
                Err(error) => {
                    tracing::debug!(
                        peer_id = %peer_id,
                        doc_id = %doc_id,
                        cid = %cid,
                        error = %error,
                        "Skipping DocSync head after blockstore access-check failure"
                    );
                    continue;
                }
            };

            let Some(collection_id) = block_context_from_data(&block_data).collection_id else {
                tracing::debug!(
                    peer_id = %peer_id,
                    doc_id = %doc_id,
                    cid = %cid,
                    "Skipping DocSync head without collection context in Controlled mode"
                );
                continue;
            };

            let is_collection_replicator = self
                .authorizer
                .peer_authorized_for_collection(peer_id.as_str(), &collection_id)
                .await;
            let is_collection_subscriber = self
                .access
                .peer_state
                .peer_subscribed_to_collection(peer_id.as_str(), &collection_id);
            let is_connected_peer = self.access.peer_state.is_connected(peer_id.as_str());

            if is_connected_peer || is_collection_replicator || is_collection_subscriber {
                authorized.push(cid);
            } else {
                tracing::debug!(
                    peer_id = %peer_id,
                    doc_id = %doc_id,
                    cid = %cid,
                    collection_id = %collection_id,
                    is_connected_peer,
                    is_collection_replicator,
                    is_collection_subscriber,
                    "Skipping DocSync head for unauthorized collection"
                );
            }
        }

        authorized
    }

    pub(super) async fn handle_doc_sync_request(
        &self,
        peer_id: PeerId,
        request: crate::message::DocSyncRequest,
        token: Option<DynResponseToken>,
    ) -> Result<()> {
        self.check_peer_is_replicator(&peer_id).await?;

        tracing::debug!(
            peer_id = %peer_id,
            doc_ids = ?request.doc_ids,
            message_id = %request.message_id,
            "Received DocSync request"
        );

        let max_doc_ids = self.runtime.max_doc_sync_request_doc_ids;
        let page_size = max_doc_ids.min(MAX_DOC_IDS);
        // Everything below reads what this peer may be told about, so a refused
        // document looks like one this node does not hold.
        let heads = PeerReadHeads {
            coordinator: self,
            peer_id: peer_id.to_string(),
            inner: Arc::clone(&self.subscriptions.head_provider),
            budget: self.reply_budget(),
        };
        let requested_snapshot = if request.paging {
            check_doc_id_limit(request.doc_ids.len(), page_size)?;
            let current = snapshot(&heads, &request.doc_ids).await.map_err(|error| {
                Error::Transport(format!("failed to snapshot DocSync documents: {error}"))
            })?;
            if request.page > 0 && request.snapshot.as_deref() != Some(current.as_str()) {
                let reply = DocSyncReply::error(
                    &request.message_id,
                    "DocSync source changed before all follower pages were read",
                );
                return self.send_doc_sync_reply(&peer_id, token, reply).await;
            }
            Some(current)
        } else {
            None
        };

        let page = if request.paging {
            match page_with_followers(
                &heads,
                &request.doc_ids,
                request.followers_only,
                request.start_after.as_deref(),
                page_size,
            )
            .await
            {
                Ok(page) => page,
                Err(error) => {
                    tracing::warn!(
                        peer_id = %peer_id,
                        error = %error,
                        "Failed to find documents following a DocSync document"
                    );
                    let reply = DocSyncReply::error(&request.message_id, DOC_SYNC_FAILED_MESSAGE);
                    self.send_doc_sync_reply(&peer_id, token, reply).await?;
                    return Err(error);
                }
            }
        } else {
            let doc_ids = match with_followers(&heads, &request.doc_ids, max_doc_ids).await {
                Ok(doc_ids) => doc_ids,
                Err(refusal) => {
                    let error = match refusal {
                        FollowerError::TooMany(refusal) => {
                            tracing::warn!(
                                peer_id = %peer_id,
                                doc_ids_count = refusal.count(),
                                max = max_doc_ids,
                                error = %refusal,
                                "DocSyncRequest exceeds configured doc ID limit, rejecting"
                            );
                            Error::from(refusal)
                        }
                        FollowerError::Lookup(error) => {
                            tracing::warn!(
                                peer_id = %peer_id,
                                error = %error,
                                "Failed to find documents following a DocSync document"
                            );
                            let reply =
                                DocSyncReply::error(&request.message_id, DOC_SYNC_FAILED_MESSAGE);
                            self.send_doc_sync_reply(&peer_id, token, reply).await?;
                            return Err(error);
                        }
                    };
                    return Err(error);
                }
            };
            DocIdPage {
                doc_ids,
                next_after: None,
                next_followers_only: false,
            }
        };
        let mut results: Vec<DocSyncItem> = Vec::new();
        for doc_id in page.doc_ids {
            let doc_id = &doc_id;
            tracing::trace!(doc_id = %doc_id, "Looking up heads for document");
            match heads.get_document_heads(doc_id).await {
                Ok(heads) => {
                    let heads = self
                        .filter_authorized_doc_heads(&peer_id, doc_id, heads)
                        .await;
                    tracing::debug!(
                        doc_id = %doc_id,
                        head_count = heads.len(),
                        "Found document heads for DocSync response"
                    );
                    if !heads.is_empty() {
                        results.push(DocSyncItem {
                            doc_id: doc_id.clone(),
                            heads: heads.iter().map(|cid| cid.to_bytes()).collect(),
                        });
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        doc_id = %doc_id,
                        error = %e,
                        "Failed to get document heads for DocSync"
                    );
                }
            }
        }

        tracing::debug!(
            peer_id = %peer_id,
            result_count = results.len(),
            "Sending DocSync response"
        );

        let mut reply = DocSyncReply::success(&request.message_id, results);
        if page.next_after.is_some() || page.next_followers_only {
            reply.next_doc_ids = request.doc_ids.clone();
        }
        reply.next_after = page.next_after;
        reply.next_followers_only = page.next_followers_only;
        reply.current_after = request.start_after;
        reply.page = request.page;
        reply.snapshot = requested_snapshot;
        if let Err(e) = self.send_doc_sync_reply(&peer_id, token, reply).await {
            tracing::debug!(
                peer_id = %peer_id,
                error = %e,
                "Failed to sign DocSync response"
            );
            return Err(e);
        }

        Ok(())
    }

    /// Record a signed DocSync request before it is sent, so its reply is
    /// checked against the IDs, cursor, page and snapshot this node chose.
    pub fn track_doc_sync_request(&self, peer_id: &PeerId, request: &DocSyncRequest) {
        if self.doc_sync_requests.insert(
            peer_id.clone(),
            request.message_id.clone(),
            DocSyncExpectation::from_request(request),
        ) {
            self.manager.diagnostics().record_doc_sync_request_evicted();
        }
    }

    pub(in crate::sync::coordinator) async fn handle_doc_sync_reply(
        &self,
        peer_id: PeerId,
        reply: DocSyncReply,
    ) -> Result<()> {
        let expected = self.doc_sync_requests.take(&peer_id, &reply.message_id);
        let expected = if reply.err_message.is_some() {
            expected.unwrap_or_else(|| DocSyncExpectation::initial(Vec::new(), false))
        } else if let Some(expected) = expected {
            expected
        } else if reply.next_after.is_none() && !reply.next_followers_only {
            DocSyncExpectation::initial(
                reply
                    .results
                    .iter()
                    .map(|item| item.doc_id.clone())
                    .collect(),
                false,
            )
        } else {
            self.manager
                .diagnostics()
                .record_doc_sync_continuation_dropped();
            tracing::warn!(
                peer_id = %peer_id,
                message_id = %reply.message_id,
                "Dropping DocSync reply with no tracked request"
            );
            return Ok(());
        };
        self.handle_doc_sync_reply_with_expectation(peer_id, reply, expected)
            .await
    }

    pub(in crate::sync::coordinator) async fn handle_doc_sync_reply_with_expectation(
        &self,
        peer_id: PeerId,
        reply: DocSyncReply,
        expected: DocSyncExpectation,
    ) -> Result<()> {
        // Error replies (backpressure nacks, access denials) carry no results;
        // without this branch they would read as an empty successful sync.
        // DocSync is a pull — the peer discarded no state on rejection — so
        // surfacing the error is the correct terminal handling here: the next
        // sync trigger (subscription event, reconnect) re-requests. A
        // puller-side backoff ladder is #1088 follow-up scope.
        if let Some(err) = reply.err_message.as_deref() {
            if crate::error::is_rate_limited_message(err) {
                tracing::warn!(
                    peer_id = %peer_id,
                    message_id = %reply.message_id,
                    "Peer rate-limited our DocSync request; will re-request on the next sync trigger"
                );
            } else {
                tracing::warn!(
                    peer_id = %peer_id,
                    message_id = %reply.message_id,
                    error = %err,
                    "DocSync request rejected by peer"
                );
            }
            return Err(Error::Transport(format!(
                "DocSync request rejected by peer {peer_id}: {err}"
            )));
        }

        tracing::info!(
            peer_id = %peer_id,
            message_id = %reply.message_id,
            results_count = reply.results.len(),
            "Processing DocSync reply"
        );
        let next = match expected.validate(&reply) {
            Ok(next) => next,
            Err(error) => {
                self.manager
                    .diagnostics()
                    .record_doc_sync_continuation_dropped();
                tracing::warn!(
                    peer_id = %peer_id,
                    message_id = %reply.message_id,
                    %error,
                    "Dropping invalid DocSync reply"
                );
                return Ok(());
            }
        };
        let mut cids_to_fetch: Vec<(Cid, String)> = Vec::new();
        let mut cids_to_remerge: Vec<(Cid, String)> = Vec::new();
        let mut docs_already_merged: Vec<(Cid, String)> = Vec::new();
        for item in &reply.results {
            let mut merged_heads: Vec<Cid> = Vec::new();
            for head_bytes in &item.heads {
                match Cid::try_from(head_bytes.as_slice()) {
                    Ok(cid) => match self.manager.blockstore().has(&cid).await {
                        Ok(true) => {
                            // Block exists locally — but it may not have been merged.
                            // Check merge status and re-trigger merge if needed,
                            // otherwise stranded docs remain invisible to queries.
                            match self.manager.blockstore().is_merged(&cid).await {
                                Ok(true) => {
                                    tracing::debug!(
                                        cid = %cid,
                                        doc_id = %item.doc_id,
                                        "Already have and merged block, skipping"
                                    );
                                    merged_heads.push(cid);
                                }
                                _ => {
                                    tracing::info!(
                                        cid = %cid,
                                        doc_id = %item.doc_id,
                                        "Block exists but not merged, scheduling re-merge"
                                    );
                                    cids_to_remerge.push((cid, item.doc_id.clone()));
                                }
                            }
                        }
                        Ok(false) => {
                            tracing::debug!(
                                cid = %cid,
                                doc_id = %item.doc_id,
                                "Need to fetch block via block sync"
                            );
                            cids_to_fetch.push((cid, item.doc_id.clone()));
                        }
                        Err(e) => {
                            tracing::warn!(
                                cid = %cid,
                                error = %e,
                                "Failed to check if block exists"
                            );
                            cids_to_fetch.push((cid, item.doc_id.clone()));
                        }
                    },
                    Err(e) => {
                        tracing::warn!(
                            doc_id = %item.doc_id,
                            error = %e,
                            "Failed to parse CID from DocSync reply"
                        );
                    }
                }
            }
            // A document whose every advertised head is merged here has
            // nothing left to merge, so no merge would ever report it; a head
            // still to fetch or re-merge reports the document when it merges.
            if merged_heads.len() == item.heads.len() && !merged_heads.is_empty() {
                match self
                    .subscriptions
                    .head_provider
                    .get_document_heads(&item.doc_id)
                    .await
                {
                    Ok(heads) if merged_heads.iter().all(|cid| heads.contains(cid)) => {
                        docs_already_merged.push((merged_heads[0], item.doc_id.clone()));
                    }
                    Ok(_) => {
                        tracing::warn!(
                            doc_id = %item.doc_id,
                            "DocSync reply paired a head with the wrong document"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(
                            doc_id = %item.doc_id,
                            %error,
                            "Failed to verify a DocSync head's document"
                        );
                    }
                }
            }
        }

        if !docs_already_merged.is_empty() {
            let event_tx = self.manager.event_sender();
            for (cid, doc_id) in docs_already_merged {
                if event_tx
                    .send(crate::sync::manager::SyncEvent::HeadsAlreadyMerged {
                        cid,
                        doc_id: doc_id.clone(),
                        collection_id: String::new(),
                    })
                    .await
                    .is_err()
                {
                    tracing::error!(
                        cid = %cid,
                        doc_id = %doc_id,
                        "Failed to report a DocSync document already merged"
                    );
                    return Err(Error::ChannelSend);
                }
            }
        }

        // Re-merge locally-present but unmerged blocks. Check if the full DAG
        // is available; if so, emit BlockReceived directly. If the DAG is
        // incomplete, fall through to the DAG fetcher so missing blocks are
        // retrieved from the source peer.
        if !cids_to_remerge.is_empty() {
            let event_tx = self.manager.event_sender();
            for (cid, doc_id) in cids_to_remerge {
                match self.manager.blockstore().get(&cid).await {
                    Ok(Some(data)) => {
                        let missing = crate::sync::manager::links::frontier_or_unknown(
                            cid,
                            crate::sync::manager::links::find_all_missing_links(
                                self.manager.blockstore().inner().as_ref(),
                                &data,
                                &self.manager.diagnostics(),
                            )
                            .await,
                            &self.manager.diagnostics(),
                        );

                        if missing.is_empty() {
                            let mut context = DagFetchContext::new(
                                doc_id.clone(),
                                String::new(),
                                String::new(),
                                peer_id.clone(),
                            )
                            .with_explicit_replicator_collections(
                                self.access.replicators.get_collections(peer_id.as_str()),
                            )
                            .with_collection_resolver(self.subscriptions.head_provider.clone());
                            if let Err(error) = context.resolve_collection_from_block(&data).await {
                                // The fetch path finds the DAG local and retries the lookup.
                                tracing::warn!(%cid, %doc_id, %error,
                                    "Failed to resolve DocSync head collection; retrying through the DAG fetcher");
                                cids_to_fetch.push((cid, doc_id));
                                continue;
                            }
                            tracing::info!(
                                cid = %cid,
                                doc_id = %doc_id,
                                "DAG complete locally, emitting BlockReceived for re-merge"
                            );
                            if event_tx
                                .send(crate::sync::manager::SyncEvent::BlockReceived {
                                    cid,
                                    doc_id: context.doc_id,
                                    collection_id: context.collection_id,
                                    creator: context.creator,
                                    sender_peer: Some(context.source_peer.to_string()),
                                    is_explicit_replicator: context.is_explicit_replicator,
                                    explicit_replay_authorization: None,
                                })
                                .await
                                .is_err()
                            {
                                tracing::error!(
                                    cid = %cid,
                                    doc_id = %doc_id,
                                    "Failed to emit BlockReceived for locally complete DocSync DAG"
                                );
                                return Err(Error::ChannelSend);
                            }
                        } else {
                            tracing::info!(
                                cid = %cid,
                                doc_id = %doc_id,
                                missing_count = missing.len(),
                                "Unmerged block has incomplete DAG, adding to fetch list"
                            );
                            cids_to_fetch.push((cid, doc_id));
                        }
                    }
                    _ => {
                        cids_to_fetch.push((cid, doc_id));
                    }
                }
            }
        }

        if !cids_to_fetch.is_empty() {
            tracing::info!(
                cid_count = cids_to_fetch.len(),
                "Spawning poll-based DAG fetchers for DocSync blocks"
            );

            let transport = self.runtime.transport.clone();
            let blockstore = self.manager.blockstore().clone();
            let event_tx = self.manager.event_sender();
            let limiter = self.runtime.dag_fetch_limiter.clone();
            let diagnostics = self.manager.diagnostics();
            let completions = self.manager.block_sync_completion_tracker();
            let head_provider = self.subscriptions.head_provider.clone();
            let source_peer = peer_id.clone();
            let explicit_replicator_collections =
                self.access.replicators.get_collections(peer_id.as_str());
            let mut fetches = Vec::with_capacity(cids_to_fetch.len());
            let mut haves_by_doc: rapidhash::RapidHashMap<String, Vec<Cid>> =
                rapidhash::RapidHashMap::default();
            for (root_cid, doc_id) in cids_to_fetch {
                let haves = match haves_by_doc.get(&doc_id) {
                    Some(haves) => haves.clone(),
                    None => {
                        let haves = self.document_haves(&doc_id).await;
                        haves_by_doc.insert(doc_id.clone(), haves.clone());
                        haves
                    }
                };
                fetches.push((root_cid, doc_id, haves));
            }

            self.spawn_background_task("doc_sync_reply_fetch_dags", async move {
                join_all(fetches.into_iter().map(|(root_cid, doc_id, haves)| {
                    let transport = transport.clone();
                    let blockstore = blockstore.clone();
                    let event_tx = event_tx.clone();
                    let source_peer = source_peer.clone();
                    let explicit_replicator_collections = explicit_replicator_collections.clone();
                    let limiter = limiter.clone();
                    let diagnostics = diagnostics.clone();
                    let completions = completions.clone();
                    let head_provider = head_provider.clone();

                    async move {
                        let Some(_claim) =
                            limiter.claim_root(root_cid, explicit_replicator_collections.clone())
                        else {
                            tracing::debug!(cid = %root_cid, "DocSync DAG already being fetched");
                            return;
                        };
                        tracing::debug!(
                            cid = %root_cid,
                            doc_id = %doc_id,
                            "Fetching DocSync DAG"
                        );
                        let alternate_providers =
                            super::super::dag_fetcher::connected_alternate_providers(
                                &transport, &root_cid,
                            )
                            .await;
                        super::super::dag_fetcher::poll_fetch_dag(
                            transport,
                            blockstore,
                            event_tx,
                            root_cid,
                            DagFetchContext::new(doc_id, String::new(), String::new(), source_peer)
                                .with_collection_resolver(head_provider)
                                .with_haves(haves)
                                .with_alternate_providers(alternate_providers)
                                .with_explicit_replicator_collections(
                                    explicit_replicator_collections,
                                )
                                .with_block_sync_completions(completions),
                            limiter,
                            diagnostics,
                        )
                        .await;
                    }
                }))
                .await;
            });
        } else {
            tracing::debug!("No blocks to fetch from DocSync reply (all local)");
        }
        if let Some(next) = next {
            let mut request = DocSyncRequest::new(next.doc_ids);
            request.paging = true;
            request.followers_only = next.followers_only;
            request.start_after = next.start_after;
            request.page = next.page;
            request.snapshot = Some(next.snapshot);
            if let Err(error) = sign_with_transport(&self.runtime.transport, &mut request) {
                tracing::warn!(
                    peer_id = %peer_id,
                    %error,
                    "Failed to sign a DocSync continuation request"
                );
            } else {
                self.track_doc_sync_request(&peer_id, &request);
                if let Err(error) = self
                    .runtime
                    .transport
                    .send_doc_sync_request(&peer_id, request)
                    .await
                {
                    tracing::warn!(
                        peer_id = %peer_id,
                        %error,
                        "Failed to send a DocSync continuation request"
                    );
                }
            }
        }
        Ok(())
    }
}
