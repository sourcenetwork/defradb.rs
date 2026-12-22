//! P2P management-relay handlers.
//!
//! These endpoints let an HTTP caller manage a P2P-only peer (node B) via this
//! node (node A). Node A relays a signed management request to B, carrying the
//! caller-minted actor token (a JWT with `aud` = B's peer-id).

use axum::{extract::State, Json};
use serde::Deserialize;

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{
    AppState, NodePermission, RemoteManageOp, RemoteManageQueryOp, RemoteManageQueryResult,
};

/// A management denial is forbidden; other relay failures are bad requests.
fn map_manage_err(source: crate::router::P2PError) -> HttpError {
    HttpError::Management(source)
}

/// Request body for a relayed mutating management operation.
#[derive(Debug, Clone, Deserialize)]
pub struct ManageRequestBody {
    /// Target peer address that node A dials.
    #[serde(rename = "Target")]
    pub target: String,
    /// Caller-minted JWT (`aud` = target peer-id).
    #[serde(rename = "AuthToken")]
    pub auth_token: String,
    /// The management operation to relay.
    #[serde(rename = "Op")]
    pub op: RemoteManageOp,
}

/// Request body for a relayed read-only management query.
#[derive(Debug, Clone, Deserialize)]
pub struct ManageQueryRequestBody {
    /// Target peer address that node A dials.
    #[serde(rename = "Target")]
    pub target: String,
    /// Caller-minted JWT (`aud` = target peer-id).
    #[serde(rename = "AuthToken")]
    pub auth_token: String,
    /// The read-only management query to relay.
    #[serde(rename = "Op")]
    pub op: RemoteManageQueryOp,
}

/// Relay a mutating management request to a P2P-only peer.
///
/// POST /api/v0/p2p/manage
///
/// Body: `{"Target": "<addr>", "AuthToken": "<jwt>", "Op": {"Kind": "...", ...}}`
///
/// Requires `P2pPeerConnect` permission when NAC is enabled (this node acts as a
/// relay: it connects to and commands the target peer).
pub async fn manage(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<ManageRequestBody>,
) -> crate::Result<Json<()>> {
    check_node_access(&state, &identity, NodePermission::P2pPeerConnect).await?;

    let manage = state.require_manage()?;

    manage
        .manage(&body.target, body.auth_token.into_bytes(), body.op)
        .await
        .map_err(map_manage_err)?;

    Ok(Json(()))
}

/// Relay a read-only management query to a P2P-only peer.
///
/// POST /api/v0/p2p/manage/query
///
/// Body: `{"Target": "<addr>", "AuthToken": "<jwt>", "Op": {"Kind": "..."}}`
///
/// Requires `P2pPeerConnect` permission when NAC is enabled.
pub async fn manage_query(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<ManageQueryRequestBody>,
) -> crate::Result<Json<RemoteManageQueryResult>> {
    check_node_access(&state, &identity, NodePermission::P2pPeerConnect).await?;

    let manage = state.require_manage()?;

    let result = manage
        .manage_query(&body.target, body.auth_token.into_bytes(), body.op)
        .await
        .map_err(map_manage_err)?;

    Ok(Json(result))
}

#[cfg(test)]
mod tests {

    #[nuclei::test]
    async fn relay_error_keeps_its_cause_status_and_message() {
        use axum::{http::StatusCode, response::IntoResponse};
        use std::error::Error as _;

        const NODE_ACP_OFF: &str = "P2P management refused: the managed node must have node \
                                    access control enabled, or run in development mode";

        for (message, status, display) in [
            (
                crate::router::MANAGE_UNAUTHORIZED,
                StatusCode::FORBIDDEN,
                "forbidden: unauthorized",
            ),
            (
                NODE_ACP_OFF,
                StatusCode::FORBIDDEN,
                &format!("forbidden: {NODE_ACP_OFF}"),
            ),
            (
                "remote operation failed",
                StatusCode::BAD_REQUEST,
                "invalid request: remote operation failed",
            ),
        ] {
            let cause = crate::router::P2PError::Management(message.to_owned());
            let error = super::map_manage_err(cause.clone());
            assert_eq!(error.to_string(), display);
            assert_eq!(
                error
                    .source()
                    .and_then(|source| source.downcast_ref::<crate::router::P2PError>()),
                Some(&cause)
            );
            let response = error.into_response();
            assert_eq!(response.status(), status);
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], message);
        }
    }

    use super::*;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    #[test]
    fn map_manage_err_unauthorized_is_forbidden() {
        let err = map_manage_err(crate::router::P2PError::Management(
            "unauthorized".to_owned(),
        ));
        assert_eq!(err.into_response().status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn map_manage_err_other_is_bad_request() {
        let err = map_manage_err(crate::router::P2PError::Management(
            "dial failed".to_owned(),
        ));
        assert_eq!(err.into_response().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn manage_request_body_deserialize() {
        let json = r#"{
            "Target": "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000",
            "AuthToken": "header.payload.sig",
            "Op": {"Kind": "CollectionAdd", "collection_ids": ["Users"]}
        }"#;
        let body: ManageRequestBody = serde_json::from_str(json).unwrap();
        assert_eq!(body.auth_token, "header.payload.sig");
        assert!(matches!(body.op, RemoteManageOp::CollectionAdd { .. }));
    }

    #[test]
    fn manage_query_request_body_deserialize() {
        let json = r#"{
            "Target": "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000",
            "AuthToken": "header.payload.sig",
            "Op": {"Kind": "ReplicatorList"}
        }"#;
        let body: ManageQueryRequestBody = serde_json::from_str(json).unwrap();
        assert!(matches!(body.op, RemoteManageQueryOp::ReplicatorList));
    }
}
