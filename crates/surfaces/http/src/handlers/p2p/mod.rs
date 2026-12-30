//! P2P endpoint handlers.
//!
//! These handlers provide HTTP access to P2P networking functionality:
//! - Node info (peer ID, addresses)
//! - Peer management (list, connect)
//! - Replicator management (list, add, remove)
//! - P2P collection management (list, add, remove)
//! - P2P document replication (list, add, remove, sync)
//!
//! All endpoints enforce NAC permissions when NAC is enabled.

use axum::extract::{rejection::JsonRejection, FromRequest, Request};
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::error::{http_error_from_backend_message, peer_refused, HttpError};
use crate::router::{peer, AppState, P2PError};

mod collections;
mod documents;
mod manage;
mod peers;
mod replicators;

/// A peer address, collection or document list, decoded before service dispatch.
pub struct PeerList(Vec<String>);

impl FromRequest<AppState> for PeerList {
    type Rejection = Response;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        match Json::<Vec<String>>::from_request(request, state).await {
            Ok(Json(items)) => Ok(Self(items)),
            Err(JsonRejection::JsonSyntaxError(_) | JsonRejection::JsonDataError(_)) => Err(
                HttpError::BadRequest("expected a JSON array of strings".into()).into_response(),
            ),
            Err(other) => Err(other.into_response()),
        }
    }
}

fn map_p2p_bad_request(error: P2PError) -> HttpError {
    match error {
        cause @ P2PError::Peer(_) => peer_refused(cause),
        P2PError::InvalidInput(message) => http_error_from_backend_message(message),
        P2PError::NotFound(message) => HttpError::NotFound(message),
        P2PError::Unauthorized(message) => HttpError::Unauthorized(message),
        P2PError::Unsupported(message) => HttpError::NotImplemented(message),
        P2PError::Transport(message) => http_error_from_backend_message(message),
        P2PError::Internal(message) => HttpError::Internal(message),
        cause => HttpError::Peer(cause),
    }
}

fn map_p2p_internal(error: P2PError) -> HttpError {
    HttpError::P2pInternal(error)
}

/// A refused sync: an adapter refusal, or a refusal before the adapter, by
/// the status its message names.
fn sync_refused(error: P2PError) -> HttpError {
    match error {
        P2PError::Peer(cause) => match *cause {
            peer::Error::Refused(error) => map_p2p_internal(error),
            _ => peer_refused(P2PError::Peer(cause)),
        },
        error => map_p2p_internal(error),
    }
}

pub use collections::{
    add_collections, list_collections, remove_collections, sync_branchable, sync_versions,
};
pub use documents::{add_documents, list_documents, remove_documents, sync_documents};
pub use manage::{manage, manage_query};
pub use peers::{
    active_peers, connect, disconnect, get_info, get_shareable_address, peer_details, sync_status,
    P2pInfoResponse, ShareableAddressResponse,
};
pub use replicators::{
    add_replicator, list_replicators, remove_replicator, ReplicatorDeleteRequest, ReplicatorRequest,
};
