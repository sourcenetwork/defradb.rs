//! Inbound management-request handlers: verify actor token, check NAC, dispatch.
//!
//! Security order is invariant: verify the actor JWT (bound to this node's
//! peer-id for replay protection), then check the actor's DID against the NAC
//! engine for the op's permission, then that the token has not expired since
//! (it is accepted within the clock skew, but acts only before its `exp`),
//! and only THEN dispatch to the controller. On any auth failure, no mutating
//! `P2POperations` method is called.
//!
//! Replies are returned UNSIGNED; the runtime signs them before sending.

use crate::P2pDocumentRequest;
use crate::{P2POperations, MANAGE_UNAUTHORIZED};
use p2p::message::{
    ManageDocRef, ManageMutateOp, ManageQueryOp, ManageQueryReply, ManageQueryRequest,
    ManageQueryResult, ManageReply, ManageRequest,
};
use p2p::transport::PeerId;
use p2p::P2PTransport;

use super::auth::{ensure_live, verify_actor_token};
use super::hooks::ManageHooks;

/// Serve an inbound manage MUTATE request: authorize+dispatch (unsigned reply),
/// sign once with this node's transport, then send the response. The
/// sign-then-send ordering is security-sensitive and lives only here. Logs and
/// drops on send failure; silently drops if signing fails (mirrors the SE serve
/// pattern in `db::merge::se::serve`).
pub async fn serve_manage_request<T>(
    hooks: &ManageHooks,
    transport: &T,
    peer_id: &PeerId,
    request: ManageRequest,
    token: Option<T::ResponseToken>,
) where
    T: P2PTransport,
{
    let mut reply = build_manage_reply(hooks.ops.as_ref(), hooks.nac.as_ref(), request).await;
    if p2p::signing::sign_with_transport(transport, &mut reply).is_ok() {
        if let Err(error) = transport.send_manage_response(peer_id, token, reply).await {
            tracing::warn!(error = %error, "failed to send manage response");
        }
    }
}

/// Serve an inbound manage QUERY request: authorize+dispatch (unsigned reply),
/// sign once with this node's transport, then send the response. Same
/// sign-then-send invariant and failure handling as [`serve_manage_request`].
pub async fn serve_manage_query_request<T>(
    hooks: &ManageHooks,
    transport: &T,
    peer_id: &PeerId,
    request: ManageQueryRequest,
    token: Option<T::ResponseToken>,
) where
    T: P2PTransport,
{
    let mut reply = build_manage_query_reply(hooks.ops.as_ref(), hooks.nac.as_ref(), request).await;
    if p2p::signing::sign_with_transport(transport, &mut reply).is_ok() {
        if let Err(error) = transport
            .send_manage_query_response(peer_id, token, reply)
            .await
        {
            tracing::warn!(error = %error, "failed to send manage query response");
        }
    }
}

/// Authorize and apply a mutating request; returns an UNSIGNED reply.
pub async fn build_manage_reply(
    ops: &dyn P2POperations,
    nac: &dyn db::NacManagerApi,
    request: ManageRequest,
) -> ManageReply {
    let mid = request.message_id.clone();
    match authorize_and_apply(ops, nac, &request).await {
        Ok(()) => ManageReply::success(&mid),
        Err(e) => ManageReply::error(&mid, &e),
    }
}

async fn authorize_and_apply(
    ops: &dyn P2POperations,
    nac: &dyn db::NacManagerApi,
    request: &ManageRequest,
) -> Result<(), String> {
    let audience = ops.local_peer_id().await.map_err(|e| e.to_string())?;
    let (actor, context) =
        verify_actor_token(&request.auth_token, &audience).map_err(|error| error.to_string())?;
    if !nac
        .check_permission(&actor.did, request.op.permission())
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(MANAGE_UNAUTHORIZED.into());
    }
    // Accepted within the clock skew, the token still acts only before exp.
    ensure_live(&context)?;
    let did_str = actor.did.to_string();
    // The manage-authorized actor acts in the request, so the P2P adapter's
    // DB-layer NAC check (`check_nac`) resolves this same, already authorized
    // actor instead of the wildcard.
    let bound = ops.bind_request(&context);
    let ops = bound.as_deref().unwrap_or(ops);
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
                    .map_err(|e| e.to_string())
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
                    .map_err(|e| e.to_string())
                }
                ManageMutateOp::CollectionAdd { collection_ids } => ops
                    .add_collections(collection_ids.clone())
                    .await
                    .map_err(|e| e.to_string()),
                ManageMutateOp::CollectionRemove { collection_ids } => ops
                    .remove_collections(collection_ids.clone())
                    .await
                    .map_err(|e| e.to_string()),
                ManageMutateOp::DocumentAdd { docs } => ops
                    .add_documents(to_doc_reqs(docs))
                    .await
                    .map_err(|e| e.to_string()),
                ManageMutateOp::DocumentRemove { docs } => ops
                    .remove_documents(to_doc_reqs(docs))
                    .await
                    .map_err(|e| e.to_string()),
                ManageMutateOp::PeerConnect { address } => {
                    ops.connect_peer(address).await.map_err(|e| e.to_string())
                }
                ManageMutateOp::PeerDisconnect { address } => ops
                    .disconnect_peer(address)
                    .await
                    .map_err(|e| e.to_string()),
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

/// Authorize and run a read-only query request; returns an UNSIGNED reply.
pub async fn build_manage_query_reply(
    ops: &dyn P2POperations,
    nac: &dyn db::NacManagerApi,
    request: ManageQueryRequest,
) -> ManageQueryReply {
    let mid = request.message_id.clone();
    let run = async {
        let audience = ops.local_peer_id().await.map_err(|e| e.to_string())?;
        let (actor, context) = verify_actor_token(&request.auth_token, &audience)
            .map_err(|error| error.to_string())?;
        if !nac
            .check_permission(&actor.did, request.op.permission())
            .await
            .map_err(|e| e.to_string())?
        {
            return Err(MANAGE_UNAUTHORIZED.to_string());
        }
        ensure_live(&context)?;
        // The manage-authorized actor acts in the request, so the P2P adapter's
        // read-side NAC check resolves this actor instead of the wildcard (as
        // the mutate serve path in `authorize_and_apply` does).
        let bound = ops.bind_request(&context);
        let ops = bound.as_deref().unwrap_or(ops);
        context
            .mirror(async move {
                Ok(match request.op {
                    ManageQueryOp::ReplicatorList => ManageQueryResult::Replicators {
                        replicators: ops
                            .get_replicators()
                            .await
                            .map_err(|e| e.to_string())?
                            .into_iter()
                            .map(to_p2p_replicator_info)
                            .collect(),
                    },
                    ManageQueryOp::CollectionList => ManageQueryResult::Strings {
                        values: ops.get_collections().await.map_err(|e| e.to_string())?,
                    },
                    ManageQueryOp::DocumentList => ManageQueryResult::Documents {
                        documents: ops
                            .get_documents()
                            .await
                            .map_err(|e| e.to_string())?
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
    use identity::Did;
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
    struct MockOps {
        peer_id: String,
        added_collections: SegQueue<String>,
        added_replicators: SegQueue<RecordedReplicator>,
        disconnected_peers: SegQueue<String>,
        documents: Vec<P2pDocumentInfo>,
    }

    impl MockOps {
        fn new(peer_id: &str) -> Self {
            Self {
                peer_id: peer_id.to_string(),
                added_collections: SegQueue::new(),
                added_replicators: SegQueue::new(),
                disconnected_peers: SegQueue::new(),
                documents: Vec::new(),
            }
        }

        fn with_documents(peer_id: &str, documents: Vec<P2pDocumentInfo>) -> Self {
            Self {
                peer_id: peer_id.to_string(),
                added_collections: SegQueue::new(),
                added_replicators: SegQueue::new(),
                disconnected_peers: SegQueue::new(),
                documents,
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

    /// NAC mock whose `check_permission` returns the wrapped bool; every other
    /// method is unreachable in these tests. `BoolNac(false)` denies,
    /// `BoolNac(true)` allows.
    struct BoolNac(bool);

    #[async_trait]
    impl db::NacManagerApi for BoolNac {
        async fn check_permission(
            &self,
            _identity: &Did,
            _permission: acp::NodePermission,
        ) -> db::nac::Result<bool> {
            Ok(self.0)
        }
        async fn initialize(&self, _owner_identity: Option<&Did>) -> db::nac::Result<()> {
            unimplemented!()
        }
        async fn status(&self) -> acp::nac::NacStatus {
            unimplemented!()
        }
        async fn owner(&self) -> Option<Did> {
            unimplemented!()
        }
        async fn is_enabled(&self) -> bool {
            unimplemented!()
        }
        async fn is_admin(&self, _identity: &Did) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn is_admin_persisted(&self, _identity: &Did) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn is_owner(&self, _identity: &Did) -> bool {
            unimplemented!()
        }
        async fn enable(&self, _owner: &Did) -> db::nac::Result<()> {
            unimplemented!()
        }
        async fn disable_as(&self, _caller: &db::NacCaller) -> db::nac::Result<()> {
            unimplemented!()
        }
        async fn re_enable_as(&self, _caller: &db::NacCaller) -> db::nac::Result<()> {
            unimplemented!()
        }
        async fn change_relationship_as(
            &self,
            _caller: &db::NacCaller,
            _request: &db::NacRelationshipRequest,
        ) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn purge(&self, _requestor: &Did) -> db::nac::Result<()> {
            unimplemented!()
        }
        async fn add_admin(&self, _requestor: &Did, _target: &Did) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn remove_admin(&self, _requestor: &Did, _target: &Did) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn add_permission_grant(
            &self,
            _requestor: &Did,
            _target: &Did,
            _permission: acp::NodePermission,
        ) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn remove_permission_grant(
            &self,
            _requestor: &Did,
            _target: &Did,
            _permission: acp::NodePermission,
        ) -> db::nac::Result<bool> {
            unimplemented!()
        }
        async fn info(&self) -> db::nac::NacInfo {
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
        let reply = build_manage_reply(&ops, &BoolNac(false), req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(
            ops.added_collections().is_empty(),
            "no side effect on denial"
        );
    }

    #[nuclei::test]
    async fn invalid_token_rejected_before_side_effects() {
        let ops = MockOps::new("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        // Token minted for a different node must not authorize against this one,
        // and AllowNac must never be reached.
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
        assert_eq!(reply.err_message(), None);
        assert_eq!(ops.added_collections(), vec!["c1".to_string()]);
    }

    /// A token that expired 30 seconds ago is accepted within the clock
    /// skew, but acts only before its `exp`: neither a mutation nor a query
    /// is dispatched for it, even when node ACP allows its actor.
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
        assert_eq!(
            reply.err_message(),
            Some("request authorization expired before dispatch")
        );
        assert!(ops.added_collections().is_empty(), "nothing was added");

        let req = ManageQueryRequest::new(ManageQueryOp::DocumentList, token);
        let reply = build_manage_query_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_query_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(true), req).await;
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
        let reply = build_manage_reply(&ops, &BoolNac(false), req).await;
        assert_eq!(reply.err_message(), Some("unauthorized"));
        assert!(
            ops.disconnected_peers().is_empty(),
            "no side effect on denial"
        );
    }
}
