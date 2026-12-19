use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;

/// Go's document at the compatibility baseline.
///
/// `build.rs` minifies and compresses `openapi-go-e152b5cab.json` at build
/// time. `crate::openapi` merges it into the served document, and these tests
/// hold the router to it. A baseline bump changes the snapshot and
/// `GO_COMPAT_COMMIT`, nothing else.
const OPENAPI_GO_ZSTD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/openapi-go.json.zst"));

pub(crate) fn openapi_go() -> String {
    let bytes = zstd::stream::decode_all(OPENAPI_GO_ZSTD)
        .expect("embedded Go OpenAPI document decompresses");
    String::from_utf8(bytes).expect("embedded Go OpenAPI document is UTF-8")
}

/// GET /openapi.json
///
/// The API as this server serves it: Go's document with every route this node
/// adds, generated from the route table (#3263). It used to be Go's file
/// verbatim; `go_rust_http_contract` in the integration tests and
/// [`crate::openapi`]'s tests hold Go's operations to coming out identical.
pub async fn get() -> impl IntoResponse {
    served()
}

/// GET /openapi.rs.json
///
/// The same document, under the name it was introduced with. An alias for one
/// release, so a client that switched to it when it was the only truthful one
/// is not broken by the move.
pub async fn generated() -> impl IntoResponse {
    served()
}

fn served() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "application/json")],
        crate::openapi::openapi_rs(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commit the snapshot was taken from. A baseline bump changes this
    /// and `GO_COMPAT_COMMIT` together; either moving alone fails the pin.
    const OPENAPI_GO_COMMIT: &str = "e152b5cab";
    use axum::body::{to_bytes, Body};
    use axum::http::{Method, Request, StatusCode};
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::mock::MockQueryExecutor;
    use crate::Server;

    fn concrete_path(path: &str) -> String {
        ["sender", "data", "name", "docID", "field", "index", "id"]
            .into_iter()
            .fold(path.to_string(), |path, parameter| {
                path.replace(&format!("{{{parameter}}}"), "probe")
            })
    }

    async fn fetch(uri: &str) -> (StatusCode, String, Value) {
        let response = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .router()
            .unwrap()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let content_type = response.headers()[CONTENT_TYPE]
            .to_str()
            .unwrap_or_default()
            .to_string();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let document = serde_json::from_slice(&body).expect("the document parses");
        (status, content_type, document)
    }

    /// The served document describes this server, not only Go: it carries
    /// routes Go has no equivalent for, which is why `/openapi.json` is no
    /// longer Go's file byte for byte.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.http.openapi")]
    async fn serves_a_document_that_describes_this_server() {
        let (status, content_type, document) = fetch("/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type, "application/json");
        assert_eq!(document["openapi"], crate::openapi::OPENAPI_VERSION);
        assert!(document["paths"]["/p2p/manage"]["post"].is_object());
        assert!(document["paths"]["/batch/start"]["post"].is_object());
    }

    /// The alias introduced with the generated document serves the same thing,
    /// so a client that adopted it keeps working.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.http.openapi")]
    async fn the_short_lived_alias_serves_the_same_document() {
        let (_, _, from_gos_name) = fetch("/openapi.json").await;
        let (_, _, from_alias) = fetch("/openapi.rs.json").await;
        assert_eq!(from_gos_name, from_alias);
    }

    /// Go's operations are carried verbatim, except the ones this server
    /// answers otherwise (`crate::openapi::DIVERGED`), so a client generated
    /// from this server's document is no worse off than one generated from
    /// Go's.
    #[nuclei::test]
    #[mantra_macros::req_test("defra.http.openapi")]
    async fn gos_operations_survive_the_replacement() {
        let (_, _, document) = fetch("/openapi.json").await;
        let go: Value = serde_json::from_str(&openapi_go()).expect("the baseline parses");
        let mut compared = 0;
        for (path, item) in go["paths"].as_object().expect("paths") {
            for (method, operation) in item.as_object().expect("path item") {
                if !is_operation(method) {
                    continue;
                }
                if crate::openapi::DIVERGED.contains(&(method.as_str(), path.as_str())) {
                    assert_ne!(
                        &document["paths"][path][method], operation,
                        "Go's diverged {method} {path} was served as Go's"
                    );
                } else {
                    assert_eq!(
                        &document["paths"][path][method], operation,
                        "Go's {method} {path} did not survive"
                    );
                }
                compared += 1;
            }
        }
        let operations = go["paths"]
            .as_object()
            .expect("paths")
            .values()
            .map(|item| {
                item.as_object()
                    .expect("path item")
                    .keys()
                    .filter(|key| is_operation(key))
                    .count()
            })
            .sum::<usize>();
        assert_eq!(compared, operations, "every operation of Go's document");
    }

    /// The mounts a documented path is served under: its own `servers` when
    /// it names them, the document's otherwise, as OpenAPI resolves them.
    fn mounts(document: &Value, item: &Value) -> Vec<String> {
        let servers = item
            .get("servers")
            .unwrap_or(&document["servers"])
            .as_array()
            .expect("servers");
        assert!(!servers.is_empty(), "a path with no server to probe");
        servers
            .iter()
            .map(|server| {
                let url = server["url"].as_str().expect("server url");
                url.trim_end_matches('/').to_string()
            })
            .collect()
    }

    /// Every path Go documents still resolves in this router, under every
    /// mount Go documents it at. The baseline is read from the tree rather
    /// than from the served body: the served body is generated from the route
    /// table, so comparing it with itself would prove nothing about Go.
    #[nuclei::test]
    async fn every_go_documented_path_exists_in_the_rust_router() {
        let app = Server::new(MockQueryExecutor::new(), edge::testing::edge())
            .router()
            .unwrap();
        let go: Value = serde_json::from_str(&openapi_go()).expect("the baseline parses");

        for (path, item) in go["paths"].as_object().expect("paths") {
            for mount in mounts(&go, item) {
                let uri = format!("{mount}{}", concrete_path(path));
                let response = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(Method::TRACE)
                            .uri(&uri)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "documented path does not resolve: {uri}"
                );
            }
        }
    }

    /// A path that names its own servers is probed there, not under the
    /// document's, so a root-mounted path in a future snapshot is probed at
    /// the root.
    #[test]
    fn a_path_is_probed_under_the_servers_it_names() {
        let document = serde_json::json!({
            "servers": [{ "url": "/api/v0" }, { "url": "/api" }],
        });
        let inherited = serde_json::json!({ "get": {} });
        let rooted = serde_json::json!({ "servers": [{ "url": "/" }], "get": {} });
        assert_eq!(mounts(&document, &inherited), ["/api/v0", "/api"]);
        assert_eq!(mounts(&document, &rooted), [""]);
    }

    /// A baseline bump changes the snapshot and the constant together; this
    /// fails if either moves alone.
    #[test]
    fn document_tracks_the_pinned_go_baseline() {
        assert_eq!(
            OPENAPI_GO_COMMIT,
            defra_version::GO_COMPAT_COMMIT,
            "the snapshot was taken from the commit the baseline names"
        );
    }

    fn is_operation(key: &str) -> bool {
        matches!(
            key,
            "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
        )
    }
}
