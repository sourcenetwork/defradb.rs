use integration_test::TestCluster;
use serde_json::json;

#[nuclei::test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
async fn multiple_root_subscriptions_keep_plain_json_transport() {
    edge::compat(async {
        let cluster = TestCluster::builder().rust_nodes(1).build().await.unwrap();
        cluster
            .client(0)
            .schema_add("type Doc { label: String } type Other { label: String }")
            .unwrap();
        let client = net::http::Client::new(edge::testing::edge());
        for (query, operation_name) in [
            ("subscription { Doc { label } Other { label } }", None),
            ("subscription { ...Fields } fragment Fields on Subscription { Doc { label } Other { label } }", None),
            ("subscription { ... on Subscription { Doc { label } Other { label } } }", None),
            ("query Read { Doc { label } } subscription Watch { Doc { label } Other { label } }", Some("Watch")),
        ] {
            let response = client
                .post(format!("{}/api/v0/graphql", cluster.api_url(0)))
                .header("Accept", "text/event-stream")
                .json(&json!({"query": query, "operationName": operation_name}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), net::http::StatusCode::OK);
            assert!(response.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("application/json"));
            let body: serde_json::Value = response.json().await.unwrap();
            assert_eq!(
                body["errors"][0]["message"],
                "parse error: subscription must have exactly one root field",
                "{query}"
            );
        }
    })
    .await;
}
