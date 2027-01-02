//! Use a fresh process for each installation: the SDK's global providers and
//! exporter configuration belong to the entire process, not to one test.
#![cfg(all(feature = "otlp", not(target_arch = "wasm32")))]

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::routing::post;
use axum::Router;
use opentelemetry::global;
use opentelemetry::trace::{Span, Tracer};
use regolith::sync::SegQueue;
use telemetry::{init, TelemetryConfig};

const MODE: &str = "DEFRA_TEST_OTLP_GLOBALS";
const HOST: &str = "fixture-host-provider";
const LOCAL: &str = "fixture-local-provider";

fn mark(name: &'static str) {
    // A cached tracer or counter would miss a provider replacement.
    global::tracer("caller").start(name).end();
    global::meter("caller")
        .u64_counter(name)
        .build()
        .add(1, &[]);
}

fn exercise(mode: &str) {
    let edge = edge::testing::edge();
    let (host, _) = init(TelemetryConfig::new(HOST, "1"), edge.clone()).unwrap();
    mark("marker.before.init");
    let mut config = TelemetryConfig::new(LOCAL, "1");
    if mode == "embedded" {
        config = config.without_global();
    }
    let (local, tracer) = init(config, edge).unwrap();
    tracer.start("marker.local.tracer").end();
    mark("marker.during.init");
    local.shutdown();
    if mode == "embedded" {
        mark("marker.after.shutdown");
    }
    host.shutdown();
}

type Exports = Arc<SegQueue<(String, Bytes)>>;

async fn receive(State(exports): State<Exports>, uri: Uri, body: Bytes) {
    exports.push((uri.path().to_owned(), body));
}

fn collect(mode: &str) -> Vec<(String, Bytes)> {
    let edge = edge::testing::edge();
    let scope = edge.scope();
    let exports = Exports::default();
    let app = Router::new()
        .route("/v1/traces", post(receive))
        .route("/v1/metrics", post(receive))
        .with_state(exports.clone());
    let listener = edge
        .block_on(nuclei::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap()
        .unwrap();
    let address = listener.get_ref().local_addr().unwrap();
    let server = scope.edge().spawn(net::server::serve(
        listener,
        None,
        app,
        scope.edge().clone(),
    ));
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "global_providers_follow_the_installation_mode"])
        .env_clear()
        .env(MODE, mode)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://{address}"))
        .env("OTEL_EXPORTER_OTLP_TIMEOUT", "3000")
        .output()
        .unwrap();
    scope.close();
    edge.block_on(server.within(Duration::from_secs(10)))
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(child.status.success(), "{mode}: {child:?}");
    std::iter::from_fn(|| exports.pop()).collect()
}

#[test]
fn global_providers_follow_the_installation_mode() {
    if let Ok(mode) = std::env::var(MODE) {
        exercise(&mode);
        return;
    }
    for mode in ["embedded", "default"] {
        let exports = collect(mode);
        // Each uncompressed OTLP request carries the service name of the
        // exporting provider alongside its span or instrument names.
        let received = |signal: &str, service: &str, marker: &str| {
            exports.iter().any(|(path, body)| {
                let contains = |s: &str| body.windows(s.len()).any(|part| part == s.as_bytes());
                path == signal && contains(service) && contains(marker)
            })
        };
        assert!(received("/v1/traces", LOCAL, "marker.local.tracer"));
        for signal in ["/v1/traces", "/v1/metrics"] {
            assert!(
                received(signal, HOST, "marker.before.init"),
                "{mode} {signal} before init"
            );
            assert_eq!(
                received(signal, HOST, "marker.during.init"),
                mode == "embedded",
                "{mode} {signal} host"
            );
            assert_eq!(
                received(signal, LOCAL, "marker.during.init"),
                mode == "default",
                "{mode} {signal} local"
            );
            if mode == "embedded" {
                assert!(
                    received(signal, HOST, "marker.after.shutdown"),
                    "{signal} after shutdown"
                );
            }
        }
    }
}
