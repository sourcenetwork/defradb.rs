//! HTTP-facing [`ManageRequester`] implementation for [`ManageClient`].
//!
//! Bridges the http-native `RemoteManage*` types (http does not depend on p2p)
//! to the p2p wire ops: parse + connect to the target via the transport, map the
//! op, send via [`ManageClient`], then map the reply (including the `unauthorized`
//! sentinel) back to an http-native result.

use crate::{
    ManageRequester, RemoteManageDocRef, RemoteManageOp, RemoteManageQueryOp,
    RemoteManageQueryResult,
};
use p2p::message::{ManageDocRef, ManageMutateOp, ManageQueryOp, ManageQueryResult};
use p2p::transport::PeerId;
use p2p::{Error, P2PTransport};

use super::client::ManageClient;

const MANAGE_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn connect(client: &ManageClient, target_addr: &str) -> p2p::Result<PeerId> {
    let (peer_id, addrs) = client.transport().parse_dial_addr(target_addr)?;
    client.transport().dial(&peer_id, addrs).await?;
    client
        .transport()
        .poll_until_connected(&peer_id, MANAGE_CONNECT_TIMEOUT)
        .await?;
    Ok(peer_id)
}

#[async_trait::async_trait]
impl ManageRequester for ManageClient {
    async fn manage(
        &self,
        target_addr: &str,
        auth_token: Vec<u8>,
        op: RemoteManageOp,
    ) -> crate::Result<()> {
        let peer_id = connect(self, target_addr).await?;

        match ManageClient::manage_network(self, &peer_id, to_mutate_op(op), auth_token).await {
            Ok(_reply) => Ok(()),
            Err(e) => Err(map_error(e)),
        }
    }

    async fn manage_query(
        &self,
        target_addr: &str,
        auth_token: Vec<u8>,
        op: RemoteManageQueryOp,
    ) -> crate::Result<RemoteManageQueryResult> {
        let peer_id = connect(self, target_addr).await?;

        let reply = ManageClient::manage_query_network(self, &peer_id, to_query_op(op), auth_token)
            .await
            .map_err(map_error)?;

        let result = reply.result.ok_or_else(|| {
            crate::Error::Management("remote returned an empty management query result".to_string())
        })?;
        Ok(to_http_query_result(result))
    }
}

/// Preserve a p2p [`Error`], normalizing the
/// authorization-denied case to the [`crate::MANAGE_UNAUTHORIZED`] sentinel so the HTTP layer
/// can detect it regardless of the inner message. A target whose node access
/// control is off refuses with text of its own, passed on as it is.
fn map_error(error: Error) -> crate::Error {
    match error {
        denied @ Error::Unauthorized(_) => {
            crate::Error::ManagementDenied(crate::CapturedCause::new(denied))
        }
        Error::Transport(refusal) if crate::management_refused(&refusal) => {
            crate::Error::Management(refusal)
        }
        other => other.into(),
    }
}

fn to_mutate_op(op: RemoteManageOp) -> ManageMutateOp {
    match op {
        RemoteManageOp::ReplicatorAdd {
            addresses,
            collection_ids,
            filters,
        } => ManageMutateOp::ReplicatorAdd {
            addresses,
            collection_ids,
            filters: http_filters_to_p2p(filters),
        },
        RemoteManageOp::ReplicatorDelete {
            addresses,
            collection_ids,
        } => ManageMutateOp::ReplicatorDelete {
            addresses,
            collection_ids,
        },
        RemoteManageOp::CollectionAdd { collection_ids } => {
            ManageMutateOp::CollectionAdd { collection_ids }
        }
        RemoteManageOp::CollectionRemove { collection_ids } => {
            ManageMutateOp::CollectionRemove { collection_ids }
        }
        RemoteManageOp::DocumentAdd { docs } => ManageMutateOp::DocumentAdd {
            docs: docs.into_iter().map(to_doc_ref).collect(),
        },
        RemoteManageOp::DocumentRemove { docs } => ManageMutateOp::DocumentRemove {
            docs: docs.into_iter().map(to_doc_ref).collect(),
        },
        RemoteManageOp::PeerConnect { address } => ManageMutateOp::PeerConnect { address },
        RemoteManageOp::PeerDisconnect { address } => ManageMutateOp::PeerDisconnect { address },
    }
}

fn http_filters_to_p2p(filters: crate::ReplicationFilters) -> p2p::ReplicationFilters {
    filters
        .into_iter()
        .map(|(key, f)| {
            let pf = match f.conditions {
                Some(conds) => p2p::ReplicationFilter::predicate(conds),
                None => p2p::ReplicationFilter::new(f.field, f.value),
            };
            (key, pf)
        })
        .collect()
}

fn to_doc_ref(doc: RemoteManageDocRef) -> ManageDocRef {
    ManageDocRef {
        collection: doc.collection,
        doc_id: doc.doc_id,
    }
}

fn to_remote_doc_ref(doc: ManageDocRef) -> RemoteManageDocRef {
    RemoteManageDocRef {
        collection: doc.collection,
        doc_id: doc.doc_id,
    }
}

fn to_query_op(op: RemoteManageQueryOp) -> ManageQueryOp {
    match op {
        RemoteManageQueryOp::ReplicatorList => ManageQueryOp::ReplicatorList,
        RemoteManageQueryOp::CollectionList => ManageQueryOp::CollectionList,
        RemoteManageQueryOp::DocumentList => ManageQueryOp::DocumentList,
    }
}

fn to_http_query_result(result: ManageQueryResult) -> RemoteManageQueryResult {
    match result {
        ManageQueryResult::Replicators { replicators } => RemoteManageQueryResult::Replicators {
            replicators: replicators
                .into_iter()
                .map(crate::to_http_replicator_info)
                .collect(),
        },
        ManageQueryResult::Strings { values } => RemoteManageQueryResult::Strings { values },
        ManageQueryResult::Documents { documents } => RemoteManageQueryResult::Documents {
            documents: documents.into_iter().map(to_remote_doc_ref).collect(),
        },
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::map_error;

    #[test]
    fn management_denial_keeps_the_sentinel_and_original_cause() {
        let error = map_error(p2p::Error::Unauthorized(
            "provider refused the actor".to_owned(),
        ));
        assert_eq!(error.to_string(), crate::MANAGE_UNAUTHORIZED);
        let crate::Error::ManagementDenied(source) = error else {
            panic!("expected a management denial")
        };
        assert!(
            matches!(source.cause(), p2p::Error::Unauthorized(reason) if reason == "provider refused the actor")
        );
    }

    #[test]
    fn a_target_without_node_access_control_is_quoted_exactly() {
        let refusal = defra_core::P2P_MANAGEMENT_REFUSED;
        let error = map_error(p2p::Error::Transport(refusal.to_owned()));
        assert!(matches!(&error, crate::Error::Management(text) if text == refusal));
        assert_eq!(error.to_string(), refusal);
    }

    #[test]
    fn management_transport_failure_keeps_its_message_and_type() {
        let error = map_error(p2p::Error::ResponseTimeout);
        assert_eq!(error.to_string(), "response timeout");
        let crate::Error::Network(source) = error else {
            panic!("expected a network cause")
        };
        assert!(matches!(source.cause(), p2p::Error::ResponseTimeout));
    }
}
