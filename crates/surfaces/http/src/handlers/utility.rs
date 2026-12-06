//! Utility endpoint handlers.
//!
//! These handlers provide HTTP access to utility operations:
//! - Database purge
//! - Node identity retrieval
//!
//! These endpoints match Go DefraDB's utility endpoints for compatibility.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::{http_error_from_operation, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::request_scope::bound;
use crate::router::{AppState, NodePermission};

/// Response for node identity endpoint (Go-compatible).
#[derive(Debug, Clone, Serialize)]
pub struct NodeIdentityResponse {
    /// The node identity's public key, hex encoded.
    #[serde(rename = "PublicKey")]
    pub public_key: Option<String>,
    /// DID used by the node to sign database mutations, when configured.
    #[serde(rename = "DID")]
    pub did: Option<String>,
}

/// GET /api/v0/node/options
pub async fn get_node_options(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Map<String, Value>>> {
    require_permission(&state, &identity, NodePermission::P2pPeerInfo).await?;
    let options = state
        .node_options
        .as_ref()
        .ok_or_else(|| HttpError::NotFound("node options not available".into()))?;
    Ok(Json((**options).clone()))
}

/// GET /api/v0/node/identity
///
/// Returns the node's DID and public key.
///
/// Requires `P2pPeerConnect` permission when NAC is enabled.
pub async fn get_node_identity(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<NodeIdentityResponse>> {
    require_permission(&state, &identity, NodePermission::P2pPeerConnect).await?;

    let did = state.node_identity_did.clone();
    let public_key = did
        .as_deref()
        .map(|did| {
            let (key_type, bytes) = crypto::parse_did_key(did)
                .map_err(|error| HttpError::Internal(error.to_string()))?;
            let public_key = crypto::public_key_from_bytes(key_type, &bytes)
                .map_err(|error| HttpError::Internal(error.to_string()))?;
            Ok::<String, HttpError>(hex::encode(public_key.raw()))
        })
        .transpose()?;

    Ok(Json(NodeIdentityResponse { public_key, did }))
}

/// GET /api/v0/debug/dump
///
/// Dumps all database key/value pairs for debugging.
///
/// Only available in development mode. Requires `DocumentRead` permission when NAC is enabled.
pub async fn dump(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<String>>> {
    require_permission(&state, &identity, NodePermission::DocumentRead).await?;

    if !state.dev_mode {
        return Err(HttpError::Forbidden(
            "dump is only available in development mode".into(),
        ));
    }

    let lines = state
        .require_dump()?
        .print_dump(&identity.context())
        .await?;
    Ok(Json(lines))
}

/// POST /api/v0/purge
///
/// Purges all data from the database.
///
/// WARNING: This is a destructive operation that cannot be undone.
///
/// Requires `DocumentUpdate` permission when NAC is enabled.
pub async fn purge(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<StatusCode> {
    require_permission(&state, &identity, NodePermission::DocumentUpdate).await?;

    if !state.dev_mode {
        return Err(HttpError::Forbidden(
            "cannot purge database when development mode is disabled".into(),
        ));
    }

    bound(state.require_collection_mgmt()?, &identity.context())
        .purge()
        .await
        .map_err(http_error_from_operation)?;

    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use crypto::PrivateKey;
    use serde_json::json;
    use tower::ServiceExt;

    use crate::mock::MockQueryExecutor;
    use crate::Server;

    #[test]
    fn test_node_identity_response_serialize() {
        let response = NodeIdentityResponse {
            public_key: Some(
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".to_string(),
            ),
            did: Some("did:key:zNodeSigner".to_string()),
        };
        let json = serde_json::to_string(&response).unwrap();
        assert!(json.contains("\"PublicKey\""));
        assert!(json.contains("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
        assert!(json.contains("\"DID\""));
        assert!(json.contains("did:key:zNodeSigner"));
        assert!(!json.contains("PeerID"));
    }

    #[test]
    fn test_node_identity_response_empty() {
        let response = NodeIdentityResponse {
            public_key: None,
            did: None,
        };
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json, json!({ "PublicKey": null, "DID": null }));
    }

    #[nuclei::test]
    async fn node_identity_derives_the_public_key_from_the_node_did() {
        let key = crypto::generate_ed25519().unwrap();
        let did = crypto::create_did_key(crypto::KeyType::Ed25519, key.public_key().raw()).unwrap();
        let expected = hex::encode(key.public_key().raw());
        let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .with_node_identity_did(did.clone())
            .router()
            .unwrap()
            .oneshot(
                Request::builder()
                    .uri("/api/v0/node/identity")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body, json!({ "PublicKey": expected, "DID": did }));
    }

    #[nuclei::test]
    async fn node_options_returns_configured_sanitized_object() {
        let options = serde_json::from_value(json!({
            "DisableP2P": true,
            "Store": {"Path": "<redacted>"},
        }))
        .unwrap();
        let app = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .with_node_options(options)
            .router()
            .unwrap();

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/v0/node/options")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["DisableP2P"], true);
        assert_eq!(body["Store"]["Path"], "<redacted>");
    }

    #[nuclei::test]
    async fn node_options_returns_not_found_when_host_does_not_supply_them() {
        let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .router()
            .unwrap()
            .oneshot(
                Request::builder()
                    .uri("/api/v0/node/options")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "node options not available");
    }
}
