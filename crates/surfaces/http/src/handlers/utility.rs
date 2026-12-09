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

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission, PurgeRefusal};

/// Response for node identity endpoint (Go-compatible).
#[derive(Debug, Clone, Serialize)]
pub struct NodeIdentityResponse {
    /// The node identity's public key, hex encoded.
    #[serde(rename = "PublicKey")]
    pub public_key: Option<String>,
    /// The node identity's DID, when configured.
    #[serde(rename = "DID")]
    pub did: Option<String>,
}

/// GET /api/v0/node/options
///
/// As Go's `GetNodeOptions`, it checks no node permission.
pub async fn get_node_options(
    State(state): State<AppState>,
) -> crate::Result<Json<Map<String, Value>>> {
    let options = state
        .node_options
        .as_ref()
        .ok_or_else(|| HttpError::NotFound("node options not available".into()))?;
    Ok(Json((**options).clone()))
}

/// GET /api/v0/node/identity
///
/// Returns the node's DID and public key, or `null` when it has no identity.
///
/// As Go's `GetNodeIdentity`, it checks no node permission.
pub async fn get_node_identity(
    State(state): State<AppState>,
) -> crate::Result<Json<Option<NodeIdentityResponse>>> {
    let Some(did) = state.node_identity_did.clone() else {
        return Ok(Json(None));
    };
    let registered_public_key =
        defra_core::signing::get_identity(&did).map(|identity| identity.public_key_hex.clone());
    let public_key = public_key_for_did(&did, registered_public_key.as_deref());

    Ok(Json(Some(NodeIdentityResponse {
        public_key,
        did: Some(did),
    })))
}

fn public_key_for_did(did: &str, registered_public_key: Option<&str>) -> Option<String> {
    crypto::parse_did_key(did)
        .ok()
        .and_then(|(key_type, bytes)| crypto::public_key_from_bytes(key_type, &bytes).ok())
        .map(|public_key| hex::encode(public_key.raw()))
        .or_else(|| registered_public_key.map(str::to_owned))
}

/// GET /api/v0/debug/dump
///
/// Dumps all database key/value pairs for debugging. Only available in
/// development mode; the core decides the caller's `read-document` access.
pub async fn dump(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<String>>> {
    let lines = state
        .require_dump()?
        .print_dump(&identity.context())
        .await?;
    Ok(Json(lines))
}

/// POST /api/v0/purge
///
/// Asks the embedding application to wipe the store and restart the node, as
/// Go's `PurgeAndRestart` does. Answered at once: the wipe runs once the node
/// has stopped serving, outside this request.
///
/// WARNING: This is a destructive operation that cannot be undone.
///
/// Requires `DocumentUpdate` permission when NAC is enabled, then the node's
/// development mode (403), then collection management (503), then a purge
/// handler (501).
pub async fn purge(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<StatusCode> {
    check_node_access(&state, &identity, NodePermission::DocumentUpdate).await?;

    // The node's own option decides, whatever the route's settings: a
    // server without a gate has no node to say it runs in development mode.
    let development = state
        .purge
        .as_ref()
        .is_some_and(|purge| purge.development());
    if !development {
        return Err(refused(PurgeRefusal::DevelopmentMode));
    }
    state.require_collection_mgmt()?;

    state
        .purge
        .as_ref()
        .ok_or(PurgeRefusal::NoHandler)
        .and_then(|purge| purge.request_purge())
        .map_err(refused)?;

    Ok(StatusCode::OK)
}

fn refused(refusal: PurgeRefusal) -> HttpError {
    match refusal {
        PurgeRefusal::DevelopmentMode => HttpError::Forbidden(refusal.to_string()),
        PurgeRefusal::NoHandler => HttpError::NotImplemented(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use crypto::PrivateKey;
    use serde_json::json;
    use std::sync::Arc;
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
        let response: Option<NodeIdentityResponse> = None;
        let json = serde_json::to_value(response).unwrap();
        assert_eq!(json, Value::Null);
    }

    #[test]
    fn an_unparseable_did_falls_back_to_its_registered_public_key() {
        assert_eq!(
            public_key_for_did("did:key:zRegisteredRemote", Some("020304")),
            Some("020304".to_string())
        );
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
    async fn node_identity_answers_an_unparseable_unregistered_did_without_a_key() {
        let did = "did:key:zRegisteredRemote";
        let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .with_node_identity_did(did.into())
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
        assert_eq!(body, json!({ "PublicKey": null, "DID": did }));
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

    /// What `POST /purge` answers on a server built by `server`.
    async fn purge_answer(server: Server) -> (StatusCode, Value) {
        let response = server
            .router()
            .unwrap()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v0/purge")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    fn server(collection_mgmt: bool) -> Server {
        let server = Server::new(MockQueryExecutor::new(), edge::testing::edge());
        match collection_mgmt {
            true => server.with_collection_mgmt_arc(Arc::new(
                crate::mock::MockCollectionManagementOperations::new(),
            )),
            false => server,
        }
    }

    struct Refusing(PurgeRefusal);

    impl crate::PurgeOperations for Refusing {
        fn request_purge(&self) -> Result<(), PurgeRefusal> {
            Err(self.0)
        }

        fn development(&self) -> bool {
            true
        }
    }

    /// A node that accepts the purge, in development mode or not.
    struct Accepting {
        development: bool,
    }

    impl crate::PurgeOperations for Accepting {
        fn request_purge(&self) -> Result<(), PurgeRefusal> {
            Ok(())
        }

        fn development(&self) -> bool {
            self.development
        }
    }

    #[nuclei::test]
    async fn the_route_asks_the_node_whether_it_is_in_development_mode() {
        let node = Arc::new(Accepting { development: true });
        let (status, _) = purge_answer(server(true).with_purge_arc(node)).await;
        assert_eq!(status, StatusCode::OK);

        let node = Arc::new(Accepting { development: false });
        let (status, body) = purge_answer(server(true).with_purge_arc(node)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"],
            "operation not permitted whilst development mode is disabled. Operation: Purge"
        );
    }

    #[nuclei::test]
    async fn purge_checks_development_mode_then_collection_management_then_a_handler() {
        // No gate means no node to say it runs in development mode.
        let (status, body) = purge_answer(server(false)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"],
            "operation not permitted whilst development mode is disabled. Operation: Purge"
        );

        // The route is collection management: a development node without it
        // answers 503.
        let node = Arc::new(Accepting { development: true });
        let (status, body) = purge_answer(server(false).with_purge_arc(node)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body["error"],
            "Collection management operations are not enabled."
        );

        let node = Arc::new(Accepting { development: true });
        let (status, _) = purge_answer(server(true).with_purge_arc(node)).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[nuclei::test]
    async fn a_node_refusing_the_purge_answers_with_its_refusal() {
        for (refusal, expected) in [
            (PurgeRefusal::DevelopmentMode, StatusCode::FORBIDDEN),
            (PurgeRefusal::NoHandler, StatusCode::NOT_IMPLEMENTED),
        ] {
            let (status, body) =
                purge_answer(server(true).with_purge_arc(Arc::new(Refusing(refusal)))).await;
            assert_eq!(status, expected);
            assert_eq!(body["error"], refusal.to_string());
        }
    }
}
