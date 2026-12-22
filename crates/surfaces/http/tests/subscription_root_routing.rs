use std::{sync::Arc, time::Duration};

use axum::{body::Body, http::Request};
use defra_http::{router::AppStateBuilder, MockQueryExecutor};
use events::ChannelBus;
use serde_json::json;
use tower::ServiceExt;

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn semantic_root_errors_keep_the_selected_subscription_on_sse() {
    edge::testing::edge()
        .block_on(async {
            // A refused open answers before it subscribes: it leaves no
            // subscriber on the bus.
            let bus = Arc::new(ChannelBus::new());
            for (query, operation_name) in [
                ("subscription { _join { label } }", None),
                (
                    "query Read { Doc { label } } subscription Watch { _join { label } }",
                    Some("Watch"),
                ),
                (
                    "subscription Watch { Doc { label } } subscription Bad { _join { label } }",
                    Some("Watch"),
                ),
            ] {
                let state =
                    AppStateBuilder::new(Arc::new(MockQueryExecutor::new()), edge::testing::edge())
                        .with_event_bus(bus.clone())
                        .build();
                let response = defra_http::create_router_with_state(state)
                    .oneshot(
                        Request::post("/api/v0/graphql")
                            .header("content-type", "application/json")
                            .header("accept", "text/event-stream")
                            .body(Body::from(
                                json!({"query": query, "operationName": operation_name})
                                    .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), axum::http::StatusCode::OK);
                assert!(response.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("text/event-stream"));
                let bytes = nuclei::time::timeout(
                    Duration::from_secs(5),
                    axum::body::to_bytes(response.into_body(), 4096),
                )
                .await
                .expect("a refused root must complete its stream")
                .unwrap();
                let text = std::str::from_utf8(&bytes).unwrap();
                assert!(text.contains("event: next"), "{text}");
                assert!(text.contains("event: complete"), "{text}");
                let data = text
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .unwrap();
                let body: serde_json::Value = serde_json::from_str(data).unwrap();
                assert_eq!(
                    body["errors"][0]["message"],
                    "Cannot query field \"_join\" on type \"Subscription\".",
                );
                assert_eq!(bus.subscriber_count(), 0);
            }
        })
        .unwrap();
}
