use axum::body::Body;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, ORIGIN,
};
use axum::http::{HeaderMap, HeaderName, Request, Response};
use defra_http::{MockQueryExecutor, Server, ServerConfig};
use tower::ServiceExt;

const SITE: &str = "https://app.example.test";
const REQUEST_HEADERS: &str = "authorization,content-type,x-defradb-tx";

async fn preflight(origin: &str, headers: &str) -> Response<Body> {
    let config = ServerConfig {
        allowed_origins: vec![SITE.to_owned()],
        ..Default::default()
    };
    let request = Request::builder()
        .method("OPTIONS")
        .uri("/api/v0/graphql")
        .header(ORIGIN, origin)
        .header(ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(ACCESS_CONTROL_REQUEST_HEADERS, headers)
        .body(Body::empty())
        .unwrap();
    Server::with_config(MockQueryExecutor::new(), config, edge::testing::edge())
        .router()
        .unwrap()
        .oneshot(request)
        .await
        .unwrap()
}

fn advertises(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers.get_all(name).iter().any(|value| {
        value
            .to_str()
            .unwrap()
            .split(',')
            .any(|item| item.trim().eq_ignore_ascii_case(token))
    })
}

#[test]
#[mantra_macros::req_test("defra.http.transaction_preflight")]
fn configured_origin_can_request_the_transaction_header() {
    edge::testing::edge()
        .block_on(async {
            let response = preflight(SITE, REQUEST_HEADERS).await;
            assert!(response.status().is_success());
            let headers = response.headers();
            assert_eq!(headers[ACCESS_CONTROL_ALLOW_ORIGIN], SITE);
            assert!(advertises(headers, ACCESS_CONTROL_ALLOW_METHODS, "POST"));
            for name in ["Content-Type", "Authorization", "X-DefraDB-Tx"] {
                assert!(
                    advertises(headers, ACCESS_CONTROL_ALLOW_HEADERS, name),
                    "missing {name}"
                );
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.transaction_preflight")]
fn preflight_keeps_origin_and_header_boundaries() {
    edge::testing::edge()
        .block_on(async {
            let response = preflight(SITE, "x-defradb-tx,x-unrelated").await;
            for token in ["X-Unrelated", "*"] {
                assert!(!advertises(
                    response.headers(),
                    ACCESS_CONTROL_ALLOW_HEADERS,
                    token
                ));
            }

            let other = "https://other.example.test";
            let response = preflight(other, REQUEST_HEADERS).await;
            for grant in response.headers().get_all(ACCESS_CONTROL_ALLOW_ORIGIN) {
                assert_ne!(grant, other);
                assert_ne!(grant, "*");
            }
        })
        .unwrap();
}
