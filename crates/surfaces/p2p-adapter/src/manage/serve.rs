//! Inbound management-request handlers: verify the actor token, then dispatch
//! as that actor.
//!
//! Security order is invariant: verify the actor JWT (bound to this node's
//! peer-id for replay protection), then check that the token has not expired
//! since (it is accepted within the clock skew, but acts only before its
//! `exp`), then run the operation with the token's actor acting in it, so the
//! core's node access check of the operation decides for that actor before
//! anything changes. A refusal answers the `unauthorized` sentinel. Any peer
//! can mint a token for a DID of its own, so while node access control is off
//! the core refuses every operation, outside development mode.
//!
//! Replies are returned UNSIGNED; the runtime signs them before sending.

use std::sync::Arc;

use defra_core::RequestContext;

use crate::P2pDocumentRequest;
use crate::{P2POperations, MANAGE_UNAUTHORIZED};
use p2p::message::{
    ManageDocRef, ManageMutateOp, ManageQueryOp, ManageQueryReply, ManageQueryRequest,
    ManageQueryResult, ManageReply, ManageRequest,
};
use p2p::transport::{DynResponseToken, DynTransport, PeerId};
use p2p::P2PTransport;

use super::auth::{ensure_live, verify_actor_token};
use super::hooks::ManageHooks;

/// Serve an inbound manage MUTATE request: authorize+dispatch (unsigned reply),
/// sign once with this node's transport, then send the response. The
/// sign-then-send ordering is security-sensitive and lives only here. Logs and
/// drops on send failure; silently drops if signing fails (mirrors the SE serve
/// pattern in `db::merge::se::serve`).
pub async fn serve_manage_request(
    hooks: &ManageHooks,
    transport: &DynTransport,
    peer_id: &PeerId,
    request: ManageRequest,
    token: Option<DynResponseToken>,
) {
    let mut reply = build_manage_reply(hooks.ops.as_ref(), request).await;
    if p2p::signing::sign_with_transport(transport, &mut reply).is_ok() {
        if let Err(error) = transport.send_manage_response(peer_id, token, reply).await {
            tracing::warn!(error = %error, "failed to send manage response");
        }
    }
}

/// Serve an inbound manage QUERY request: authorize+dispatch (unsigned reply),
/// sign once with this node's transport, then send the response. Same
/// sign-then-send invariant and failure handling as [`serve_manage_request`].
pub async fn serve_manage_query_request(
    hooks: &ManageHooks,
    transport: &DynTransport,
    peer_id: &PeerId,
    request: ManageQueryRequest,
    token: Option<DynResponseToken>,
) {
    let mut reply = build_manage_query_reply(hooks.ops.as_ref(), request).await;
    if p2p::signing::sign_with_transport(transport, &mut reply).is_ok() {
        if let Err(error) = transport
            .send_manage_query_response(peer_id, token, reply)
            .await
        {
            tracing::warn!(error = %error, "failed to send manage query response");
        }
    }
}

/// Apply a mutating request as the actor its token names; returns an UNSIGNED
/// reply.
pub async fn build_manage_reply(ops: &dyn P2POperations, request: ManageRequest) -> ManageReply {
    let mid = request.message_id.clone();
    match authorize_and_apply(ops, &request).await {
        Ok(()) => ManageReply::success(&mid),
        Err(e) => ManageReply::error(&mid, &e),
    }
}

/// The reply text for a refused operation: the core's node access refusal is
/// the [`MANAGE_UNAUTHORIZED`] sentinel the requesting node maps back.
fn reply_error(error: crate::P2PError) -> String {
    match error {
        crate::P2PError::Unauthorized(_) => MANAGE_UNAUTHORIZED.to_string(),
        other => other.to_string(),
    }
}

/// The DID `auth_token` proves, the context it acts in, and `ops` bound to that
/// context, so the P2P adapter's node access check (`check_nac`) decides for
/// the actor before an operation changes anything. Operations that cannot be
/// bound would run unchecked, so they are refused.
async fn bind_actor(
    ops: &dyn P2POperations,
    auth_token: &[u8],
) -> Result<(String, RequestContext, Arc<dyn P2POperations>), String> {
    let audience = ops.local_peer_id().await.map_err(reply_error)?;
    let (actor, context) =
        verify_actor_token(auth_token, &audience).map_err(|error| error.to_string())?;
    // Accepted within the clock skew, the token still acts only before exp.
    ensure_live(&context)?;
    let context = context.with_node_acp_required();
    let bound = ops
        .bind_request(&context)
        .ok_or_else(|| MANAGE_UNAUTHORIZED.to_string())?;
    Ok((actor.did.to_string(), context, bound))
}

async fn authorize_and_apply(
    ops: &dyn P2POperations,
    request: &ManageRequest,
) -> Result<(), String> {
    let (did_str, context, ops) = bind_actor(ops, &request.auth_token).await?;
    context
        .mirror(async {
            match &request.op {
                ManageMutateOp::ReplicatorAdd {
                    addresses,
                    collection_ids,
                    filters,
                } => {
                    if addresses.len() > 1 {
                        return Err("replicator add supports at most one address".to_string());
                    }
                    let http_filters = p2p_filters_to_http(filters)?;
                    ops.add_replicator(
                        collection_ids.clone(),
                        addresses.first().map(|s| s.as_str()),
                        http_filters,
                        vec![],
                        Some(did_str.as_str()),
                    )
                    .await
                    .map_err(reply_error)
                }
                ManageMutateOp::ReplicatorDelete {
                    addresses,
                    collection_ids,
                } => {
                    if addresses.len() > 1 {
                        return Err("replicator delete supports at most one address".to_string());
                    }
                    ops.remove_replicator(
                        collection_ids.clone(),
                        addresses.first().map(|s| s.as_str()),
                    )
                    .await
                    .map_err(reply_error)
                }
                ManageMutateOp::CollectionAdd { collection_ids } => ops
                    .add_collections(collection_ids.clone())
                    .await
                    .map_err(reply_error),
                ManageMutateOp::CollectionRemove { collection_ids } => ops
                    .remove_collections(collection_ids.clone())
                    .await
                    .map_err(reply_error),
                ManageMutateOp::DocumentAdd { docs } => ops
                    .add_documents(to_doc_reqs(docs))
                    .await
                    .map_err(reply_error),
                ManageMutateOp::DocumentRemove { docs } => ops
                    .remove_documents(to_doc_reqs(docs))
                    .await
                    .map_err(reply_error),
                ManageMutateOp::PeerConnect { address } => {
                    ops.connect_peer(address).await.map_err(reply_error)
                }
                ManageMutateOp::PeerDisconnect { address } => {
                    ops.disconnect_peer(address).await.map_err(reply_error)
                }
            }
        })
        .await
}

fn p2p_filters_to_http(
    filters: &p2p::ReplicationFilters,
) -> Result<crate::ReplicationFilters, String> {
    let mut out = crate::ReplicationFilters::new();
    for (key, f) in filters {
        match f {
            p2p::ReplicationFilter::Predicate(map) => {
                out.insert(
                    key.clone(),
                    crate::ReplicationFilter::predicate(map.clone()),
                );
            }
            _ => {
                return Err(format!(
                    "replication filter for collection '{key}' uses a form unsupported over the manage relay"
                ));
            }
        }
    }
    Ok(out)
}

fn to_doc_reqs(docs: &[ManageDocRef]) -> Vec<P2pDocumentRequest> {
    docs.iter()
        .map(|d| P2pDocumentRequest {
            collection: d.collection.clone(),
            doc_id: d.doc_id.clone(),
        })
        .collect()
}

/// Run a read-only query request as the actor its token names; returns an
/// UNSIGNED reply.
pub async fn build_manage_query_reply(
    ops: &dyn P2POperations,
    request: ManageQueryRequest,
) -> ManageQueryReply {
    let mid = request.message_id.clone();
    let run = async {
        let (_, context, ops) = bind_actor(ops, &request.auth_token).await?;
        context
            .mirror(async move {
                Ok::<_, String>(match request.op {
                    ManageQueryOp::ReplicatorList => ManageQueryResult::Replicators {
                        replicators: ops
                            .get_replicators()
                            .await
                            .map_err(reply_error)?
                            .into_iter()
                            .map(to_p2p_replicator_info)
                            .collect(),
                    },
                    ManageQueryOp::CollectionList => ManageQueryResult::Strings {
                        values: ops.get_collections().await.map_err(reply_error)?,
                    },
                    ManageQueryOp::DocumentList => ManageQueryResult::Documents {
                        documents: ops
                            .get_documents()
                            .await
                            .map_err(reply_error)?
                            .into_iter()
                            .map(|d| ManageDocRef {
                                collection: d.collection,
                                doc_id: d.doc_id,
                            })
                            .collect(),
                    },
                })
            })
            .await
    };
    match run.await {
        Ok(result) => ManageQueryReply::success(&mid, result),
        Err(e) => ManageQueryReply::error(&mid, &e),
    }
}

/// Convert the HTTP-facing replicator info into the P2P wire type expected by
/// `ManageQueryResult::Replicators`.
///
/// The HTTP type carries the full address list and an `Option<u8>` status,
/// whereas the wire type carries an `addresses` list and a typed
/// `ReplicatorStatus`. An unknown status byte falls back to the default.
///
/// The HTTP `last_status_change` is an RFC3339 string produced by
/// `last_status_change_go_string()`; we parse it back into the wire type's
/// `DateTime<Utc>` so the timestamp survives the round-trip. An absent or
/// unparseable value leaves the Go zero default from `from_raw`.
fn to_p2p_replicator_info(info: crate::ReplicatorInfo) -> p2p::ReplicatorInfo {
    let mut out = p2p::ReplicatorInfo::from_raw(
        info.id.unwrap_or_default(),
        info.collections,
        info.addresses,
    );
    out.filters = info
        .filters
        .into_iter()
        .map(|(collection, filter)| {
            let p2p_filter = match filter.conditions {
                Some(conds) => p2p::ReplicationFilter::predicate(conds),
                None => p2p::ReplicationFilter::new(filter.field, filter.value),
            };
            (collection, p2p_filter)
        })
        .collect();
    out.status = info
        .status
        .map(|s| p2p::ReplicatorStatus::try_from(s).unwrap_or_default())
        .unwrap_or_default();
    if let Some(ts) = info
        .last_status_change
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    {
        out.last_status_change = ts.with_timezone(&chrono::Utc);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::P2PResult;
    use crate::{
        ExplicitReplayCapabilityInput, P2pDocumentInfo, P2pDocumentRequest, ReplicatorInfo,
    };
    use async_trait::async_trait;
    use kovan_queue::seg_queue::SegQueue;
    use p2p::message::Message;

    type RecordedReplicator = (Vec<String>, Option<String>, crate::ReplicationFilters);

    /// Pops every recorded call, oldest first.
    fn drain<T: 'static>(queue: &SegQueue<T>) -> Vec<T> {
        let mut items = Vec::new();
        while let Some(item) = queue.pop() {
            items.push(item);
        }
        items
    }

    /// Records mutating calls so tests can prove no side effect occurred.
    /// A refusing one answers as the core does for an actor without the
    /// operation's node permission: refused, nothing recorded.
    #[derive(Clone)]
    struct MockOps {
        peer_id: String,
        refuses: bool,
        binds: bool,
        added_collections: Arc<SegQueue<String>>,
        added_replicators: Arc<SegQueue<RecordedReplicator>>,
        disconnected_peers: Arc<SegQueue<String>>,
        documents: Vec<P2pDocumentInfo>,
    }

    impl MockOps {
        fn new(peer_id: &str) -> Self {
            Self {
                peer_id: peer_id.to_string(),
                refuses: false,
                binds: true,
                added_collections: Arc::new(SegQueue::new()),
                added_replicators: Arc::new(SegQueue::new()),
                disconnected_peers: Arc::new(SegQueue::new()),
                documents: Vec::new(),
            }
        }

        fn refusing(peer_id: &str) -> Self {
            Self {
                refuses: true,
                ..Self::new(peer_id)
            }
        }

        /// The core's refusal when this mock refuses.
        fn check(&self) -> P2PResult<()> {
            match self.refuses {
                true => Err(crate::P2PError::Unauthorized(
                    "not authorized to perform operation".into(),
                )),
                false => Ok(()),
            }
        }

        fn with_documents(peer_id: &str, documents: Vec<P2pDocumentInfo>) -> Self {
            Self {
                documents,
                ..Self::new(peer_id)
            }
        }

        fn added_collections(&self) -> Vec<String> {
            drain(&self.added_collections)
        }

        fn added_replicators(&self) -> Vec<RecordedReplicator> {
            drain(&self.added_replicators)
        }

        fn disconnected_peers(&self) -> Vec<String> {
            drain(&self.disconnected_peers)
        }
    }

    #[async_trait]
    impl P2POperations for MockOps {
        /// Binds only a context that requires node access control, as every
        /// management request must carry.
        fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn P2POperations>> {
            (self.binds && context.node_acp_required())
                .then(|| Arc::new(self.clone()) as Arc<dyn P2POperations>)
        }
        async fn local_peer_id(&self) -> P2PResult<String> {
            Ok(self.peer_id.clone())
        }
        async fn listen_addresses(&self) -> P2PResult<Vec<String>> {
            unimplemented!()
        }
        async fn connected_peers(&self) -> P2PResult<Vec<String>> {
            unimplemented!()
        }
        async fn connect_peer(&self, _addr: &str) -> P2PResult<()> {
            unimplemented!()
        }
        async fn disconnect_peer(&self, addr: &str) -> P2PResult<()> {
            self.check()?;
            self.disconnected_peers.push(addr.to_string());
            Ok(())
        }
        async fn get_replicators(&self) -> P2PResult<Vec<ReplicatorInfo>> {
            unimplemented!()
        }
        async fn add_replicator(
            &self,
            collections: Vec<String>,
            addr: Option<&str>,
            filters: crate::ReplicationFilters,
            _explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
            _expected_authorizer_did: Option<&str>,
        ) -> P2PResult<()> {
            self.added_replicators
                .push((collections, addr.map(|s| s.to_string()), filters));
            Ok(())
        }
        async fn remove_replicator(
            &self,
            _collections: Vec<String>,
            _addr: Option<&str>,
        ) -> P2PResult<()> {
            unimplemented!()
        }
        async fn get_collections(&self) -> P2PResult<Vec<String>> {
            unimplemented!()
        }
        async fn add_collections(&self, collections: Vec<String>) -> P2PResult<()> {
            self.check()?;
            for collection in collections {
                self.added_collections.push(collection);
            }
            Ok(())
        }
        async fn remove_collections(&self, _collections: Vec<String>) -> P2PResult<()> {
            unimplemented!()
        }
        async fn get_documents(&self) -> P2PResult<Vec<P2pDocumentInfo>> {
            Ok(self.documents.clone())
        }
        async fn add_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
            unimplemented!()
        }
        async fn remove_documents(&self, _docs: Vec<P2pDocumentRequest>) -> P2PResult<()> {
            unimplemented!()
        }
        async fn sync_documents(
            &self,
            _collection_name: &str,
            _doc_ids: Vec<String>,
            _timeout: Option<std::time::Duration>,
        ) -> P2PResult<()> {
            unimplemented!()
        }
        async fn sync_branchable_collection(&self, _collection_id: &str) -> P2PResult<()> {
            unimplemented!()
        }
        async fn sync_collection_versions(&self, _version_ids: Vec<String>) -> P2PResult<()> {
            unimplemented!()
        }
    }

    #[test]
    fn replicator_timestamp_survives_round_trip() {
        let http = ReplicatorInfo {
            id: Some("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c".into()),
            collections: vec!["c1".into()],
            addresses: vec![
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                    .into(),
            ],
            status: Some(1),
            last_status_change: Some("2024-03-14T15:09:26.535Z".into()),
            filters: Default::default(),
        };
        let out = to_p2p_replicator_info(http);
        assert_eq!(
            out.last_status_change_go_string(),
            "2024-03-14T15:09:26.535Z"
        );
        assert_eq!(out.status, p2p::ReplicatorStatus::Inactive);
        assert_eq!(
            out.addresses_str(),
            &[
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                    .to_string()
            ]
        );
    }

    fn check_listing(filter: p2p::ReplicationFilter, expected: serde_json::Value) {
        let mut peer = p2p::ReplicatorInfo::from_raw("peer".into(), vec!["User".into()], vec![]);
        peer.filters.insert("User".into(), filter.clone());
        let mut listing = crate::to_http_replicator_info(peer);
        let mut wire = serde_json::to_value(&listing).unwrap();
        assert_eq!(wire["filters"]["User"], expected);
        listing.filters = serde_json::from_value(wire["filters"].take()).unwrap();
        assert_eq!(to_p2p_replicator_info(listing).filters["User"], filter);
    }

    #[test]
    #[mantra_macros::req_test("defra.replicator_filter.listing")]
    fn replicator_listing_keeps_sibling_operators() {
        use serde_json::json;
        for conditions in [
            json!({"age": {"_eq": 5, "_gt": 10}}),
            json!({"age": {"_gt": 10, "_eq": 5}}),
            json!({"age": {"_eq": 5}, "name": {"_eq": "Sam"}}),
            json!({"age": {"_gt": 10}}),
        ] {
            check_listing(
                p2p::ReplicationFilter::predicate(conditions.as_object().unwrap().clone()),
                json!({"Conditions": conditions}),
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.replicator_filter.listing")]
    fn a_single_equality_keeps_the_legacy_shape() {
        check_listing(
            p2p::ReplicationFilter::eq("age", 5.into()),
            serde_json::json!({"Field": "age", "Value": 5}),
        );
    }

    /// A rich (non-`_eq`) predicate must survive the reply-path http->p2p
    /// conversion intact. Reconstructing via `new(field, value)` would ignore
    /// `conditions` and corrupt it into `Predicate({"": {"_eq": null}})`.
    #[test]
    fn replicator_rich_filter_survives_round_trip() {
        let conds: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({ "name": { "_in": ["keep", "also"] } }))
                .unwrap();
        let mut filters = crate::ReplicationFilters::new();
        filters.insert(
            "User".into(),
            crate::ReplicationFilter::predicate(conds.clone()),
        );
        let http = ReplicatorInfo {
            id: Some("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c".into()),
            collections: vec!["User".into()],
            addresses: vec![
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                    .into(),
            ],
            status: Some(0),
            last_status_change: None,
            filters,
        };
        let out = to_p2p_replicator_info(http);
        match out.filters.get("User").expect("filter present for User") {
            p2p::ReplicationFilter::Predicate(m) => assert_eq!(m, &conds),
            other => panic!("expected predicate filter to round-trip, got {other:?}"),
        }
    }

    #[nuclei::test]
    async fn unauthorized_rejected_before_side_effects() {
        let ops =
            MockOps::refusing("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::CollectionAdd {
                collection_ids: vec!["c1".into()],
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(
            ops.added_collections().is_empty(),
            "no side effect on denial"
        );
    }

    /// Operations that cannot be bound to the actor would skip its node access
    /// check: neither a mutation nor a query runs on them.
    #[nuclei::test]
    async fn operations_that_cannot_be_bound_are_refused() {
        let this = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let ops = MockOps {
            binds: false,
            ..MockOps::new(this)
        };
        let token = crate::manage::auth::mint_token_for(this).0;
        let req = ManageRequest::new(
            ManageMutateOp::CollectionAdd {
                collection_ids: vec!["c1".into()],
            },
            token.clone(),
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(ops.added_collections().is_empty(), "nothing was added");

        let req = ManageQueryRequest::new(ManageQueryOp::DocumentList, token);
        let reply = build_manage_query_reply(&ops, req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(reply.result.is_none(), "no documents were listed");
    }

    #[nuclei::test]
    async fn invalid_token_rejected_before_side_effects() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        // Token minted for a different node must not authorize against this
        // one, and the operation must never run.
        let token = crate::manage::auth::mint_token_for(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::CollectionAdd {
                collection_ids: vec!["c1".into()],
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert!(reply.err_message().is_some());
        assert!(
            ops.added_collections().is_empty(),
            "no side effect on token rejection"
        );
    }

    #[nuclei::test]
    async fn authorized_dispatches_to_controller() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::CollectionAdd {
                collection_ids: vec!["c1".into()],
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), None);
        assert_eq!(ops.added_collections(), vec!["c1".to_string()]);
    }

    /// A token that expired 30 seconds ago is accepted within the clock
    /// skew, but acts only before its `exp`: neither a mutation nor a query
    /// is dispatched for it.
    #[nuclei::test]
    async fn a_token_expired_within_the_skew_dispatches_nothing() {
        let this = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let ops = MockOps::with_documents(
            this,
            vec![P2pDocumentInfo {
                collection: "User".into(),
                doc_id: "bae-doc-1".into(),
            }],
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = crate::manage::auth::mint_token_expiring_at(this, now - 30);

        let req = ManageRequest::new(
            ManageMutateOp::CollectionAdd {
                collection_ids: vec!["c1".into()],
            },
            token.clone(),
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(
            reply.err_message(),
            Some("request authorization expired before dispatch")
        );
        assert!(ops.added_collections().is_empty(), "nothing was added");

        let req = ManageQueryRequest::new(ManageQueryOp::DocumentList, token);
        let reply = build_manage_query_reply(&ops, req).await;
        assert_eq!(
            reply.err_message(),
            Some("request authorization expired before dispatch")
        );
        assert!(reply.result.is_none(), "no documents were listed");
    }

    #[nuclei::test]
    async fn replicator_add_multi_address_rejected_without_side_effects() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::ReplicatorAdd {
                addresses: vec![
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.1.1.1:9000"
                        .into(),
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@2.2.2.2:9000"
                        .into(),
                ],
                collection_ids: vec!["c1".into()],
                filters: Default::default(),
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        let msg = reply.err_message().expect("expected an error reply");
        assert_ne!(msg, "unauthorized");
        assert!(
            msg.contains("at most one address"),
            "error should explain the address-count limit, got: {msg}"
        );
        assert!(
            ops.added_replicators().is_empty(),
            "no side effect when rejecting multi-address replicator add"
        );
    }

    #[nuclei::test]
    async fn replicator_add_single_address_dispatches() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::ReplicatorAdd {
                addresses: vec![
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.1.1.1:9000"
                        .into(),
                ],
                collection_ids: vec!["c1".into()],
                filters: Default::default(),
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), None);
        assert_eq!(
            ops.added_replicators(),
            vec![(
                vec!["c1".to_string()],
                Some(
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.1.1.1:9000"
                        .to_string()
                ),
                crate::ReplicationFilters::new()
            )]
        );
    }

    #[nuclei::test]
    async fn replicator_add_forwards_filters() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let mut conds = serde_json::Map::new();
        conds.insert(
            "agent_did".to_string(),
            serde_json::json!({ "_eq": "did:key:alice" }),
        );
        let mut filters = p2p::ReplicationFilters::new();
        filters.insert("User".to_string(), p2p::ReplicationFilter::predicate(conds));
        let req = ManageRequest::new(
            ManageMutateOp::ReplicatorAdd {
                addresses: vec![
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.1.1.1:9000"
                        .into(),
                ],
                collection_ids: vec!["User".into()],
                filters,
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), None);
        let recorded = ops.added_replicators();
        assert_eq!(recorded.len(), 1);
        let (_collections, _addr, http_filters) = &recorded[0];
        assert!(
            !http_filters.is_empty(),
            "relayed filters must reach add_replicator non-empty"
        );
        assert!(
            http_filters.contains_key("User"),
            "the User collection filter must survive the relay"
        );
    }

    #[nuclei::test]
    async fn document_list_returns_documents() {
        let ops = MockOps::with_documents(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            vec![
                P2pDocumentInfo {
                    collection: "User".into(),
                    doc_id: "bae-doc-1".into(),
                },
                P2pDocumentInfo {
                    collection: "User".into(),
                    doc_id: "bae-doc-2".into(),
                },
            ],
        );
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageQueryRequest::new(ManageQueryOp::DocumentList, token);
        let reply = build_manage_query_reply(&ops, req).await;
        assert_eq!(reply.err_message(), None);
        match reply.result {
            Some(ManageQueryResult::Documents { documents }) => {
                assert_eq!(
                    documents,
                    vec![
                        ManageDocRef {
                            collection: "User".into(),
                            doc_id: "bae-doc-1".into(),
                        },
                        ManageDocRef {
                            collection: "User".into(),
                            doc_id: "bae-doc-2".into(),
                        },
                    ]
                );
            }
            other => panic!("expected a Documents result, got {other:?}"),
        }
    }

    #[nuclei::test]
    async fn peer_disconnect_dispatches() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::PeerDisconnect {
                address:
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                        .into(),
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), None);
        assert_eq!(
            ops.disconnected_peers(),
            vec![
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                    .to_string()
            ]
        );
    }

    #[nuclei::test]
    async fn peer_disconnect_unauthorized_rejected_before_side_effects() {
        let ops =
            MockOps::refusing("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let token = crate::manage::auth::mint_token_for(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        )
        .0;
        let req = ManageRequest::new(
            ManageMutateOp::PeerDisconnect {
                address:
                    "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:9000"
                        .into(),
            },
            token,
        );
        let reply = build_manage_reply(&ops, req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(
            ops.disconnected_peers().is_empty(),
            "no side effect on denial"
        );
    }
}
