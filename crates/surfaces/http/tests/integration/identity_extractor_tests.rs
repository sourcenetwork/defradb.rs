//! Identity extractor tests: the caller a route served without the auth
//! middleware sees, checked against the request's `Host`.

use std::time::Duration;

use axum::{
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, header::HOST, Request, StatusCode},
    response::IntoResponse,
};
use crypto::keys::PrivateKey;
use identity::auth::Rejection;
use identity::{new_token, Did, Identity, RawIdentity};

use defra_http::{ExtractIdentity, IdentityExtractionError};

/// Test host used for audience validation
const TEST_HOST: &str = "localhost:9181";

fn bearer_for<P>(private_key: P) -> (String, Did)
where
    P: PrivateKey + 'static,
{
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let did = identity.did().unwrap();
    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some(TEST_HOST.to_lowercase()),
        None,
    )
    .unwrap();
    (String::from_utf8(token).unwrap(), did)
}

fn create_test_token() -> (String, Did) {
    bearer_for(crypto::generate_ed25519().unwrap())
}

async fn extract(
    host: Option<&str>,
    auth_header: Option<&str>,
) -> Result<ExtractIdentity, IdentityExtractionError> {
    let mut builder = Request::builder().uri("/test");
    if let Some(host) = host {
        builder = builder.header(HOST, host);
    }
    if let Some(header) = auth_header {
        builder = builder.header(AUTHORIZATION, header);
    }
    let (mut parts, _body) = builder.body(()).unwrap().into_parts();
    ExtractIdentity::from_request_parts(&mut parts, &()).await
}

fn run<F>(test: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    edge::testing::edge().block_on(test).unwrap();
}

#[test]
fn no_token_is_anonymous_with_or_without_host() {
    run(async {
        for (host, header) in [
            (Some(TEST_HOST), None),
            (Some(TEST_HOST), Some("Bearer ")),
            (None, None),
            (None, Some("Bearer ")),
        ] {
            let identity = extract(host, header).await.unwrap();
            assert!(identity.is_anonymous(), "{host:?} {header:?}");
            assert_eq!(identity.context().identity(), None);
        }
    });
}

#[test]
fn a_valid_token_acts_as_its_signer_with_its_token_and_expiry() {
    run(async {
        let (token, did) = create_test_token();
        for header in [
            format!("Bearer {token}"),
            format!("bearer {token}"),
            format!("Bearer   {token}  "),
        ] {
            let identity = extract(Some("LOCALHOST:9181"), Some(&header))
                .await
                .unwrap();
            assert_eq!(identity.did(), Some(&did));
            let context = identity.context();
            assert_eq!(context.identity(), Some(did.as_str()));
            assert_eq!(context.bearer_token_for(did.as_str()), Some(token.clone()));
            assert!(context.authorization_expiration().is_some());
        }
    });
}

#[test]
fn test_secp256r1_bearer_token_extracts_did() {
    run(async {
        let (token, did) = bearer_for(crypto::generate_secp256r1().unwrap());
        let identity = extract(Some(TEST_HOST), Some(&format!("Bearer {token}")))
            .await
            .unwrap();
        assert!(!identity.is_anonymous());
        assert_eq!(identity.did(), Some(&did));
    });
}

/// A request that already carries a context keeps every restriction it set:
/// only who it acts as, its bearer and its expiry come from the header, and
/// an anonymous request drops an identity the context carried.
#[test]
fn the_request_context_keeps_its_restrictions_and_takes_the_headers_caller() {
    run(async {
        let (token, did) = create_test_token();
        let inherited = defra_core::RequestContext::default()
            .with_identity(Some("did:key:inherited".to_owned()))
            .with_bearer(
                Some("did:key:inherited".to_owned()),
                Some("inherited-token".to_owned()),
            )
            .with_authorization_expiration(Some(1))
            .with_dac_bypass_denied();
        let bearer = format!("Bearer {token}");
        for header in [Some(bearer.as_str()), None] {
            let (mut parts, _body) = Request::builder()
                .uri("/test")
                .header(HOST, TEST_HOST)
                .body(())
                .unwrap()
                .into_parts();
            if let Some(header) = header {
                parts.headers.insert(AUTHORIZATION, header.parse().unwrap());
            }
            parts.extensions.insert(inherited.clone());
            let context = ExtractIdentity::from_request_parts(&mut parts, &())
                .await
                .unwrap()
                .context();

            assert!(context.dac_bypass_denied(), "{header:?}");
            assert_eq!(context.bearer_token_for("did:key:inherited"), None);
            match header {
                Some(_) => {
                    assert_eq!(context.identity(), Some(did.as_str()));
                    assert_eq!(context.bearer_token_for(did.as_str()), Some(token.clone()));
                    assert_ne!(context.authorization_expiration(), Some(1));
                    assert!(context.authorization_expiration().is_some());
                }
                None => {
                    assert_eq!(context.identity(), None);
                    assert_eq!(context.authorization_expiration(), None);
                }
            }
        }
    });
}

#[test]
fn a_refused_token_answers_403_with_gos_reason() {
    run(async {
        let (token, _) = create_test_token();
        let cases = [
            (
                Some(TEST_HOST),
                "Basic abc".to_owned(),
                Rejection::InvalidToken,
            ),
            (
                Some(TEST_HOST),
                format!("BEARER {token}"),
                Rejection::InvalidToken,
            ),
            (
                Some(TEST_HOST),
                "Bearer not-a-jwt".to_owned(),
                Rejection::InvalidToken,
            ),
            (
                Some("other-host:9181"),
                format!("Bearer {token}"),
                Rejection::AudienceMismatch,
            ),
            (None, format!("Bearer {token}"), Rejection::AudienceMismatch),
        ];
        for (host, header, rejection) in cases {
            let error = extract(host, Some(&header)).await.unwrap_err();
            assert!(
                matches!(&error, IdentityExtractionError::Rejected(refused) if *refused == rejection),
                "{header}: {error}"
            );
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"], rejection.to_string());
        }
    });
}
