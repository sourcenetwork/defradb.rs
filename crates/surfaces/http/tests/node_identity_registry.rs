use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use crypto::{Key, PrivateKey};
use defra_core::signing::{IdentityHold, SigningConfig, SigningKeyType};
use defra_http::mock::MockQueryExecutor;
use defra_http::Server;
use serde_json::{json, Value};
use tower::ServiceExt;

#[nuclei::test]
async fn an_unparseable_node_did_uses_its_registered_public_key() {
    let key = crypto::generate_ed25519().unwrap();
    let public_key = key.public_key().raw().to_vec();
    let expected = hex::encode(&public_key);
    let did = format!("did:example:registered-{expected}");
    assert!(crypto::parse_did_key(&did).is_err());
    let _hold = IdentityHold::new(
        &did,
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: SigningConfig::private_key_bytes_from_slice(key.raw()),
            public_key_bytes: public_key,
            public_key_hex: expected.clone(),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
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
    let response: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(response, json!({"DID": did, "PublicKey": expected}));
}
