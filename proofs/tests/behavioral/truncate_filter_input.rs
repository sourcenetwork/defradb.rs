//! Exercise the shipped argument parser and observe the rows on a live node.
use crate::support::{self, TestCluster};
use serde_json::json;
use std::process::Command;

#[nuclei::test]
async fn an_empty_filter_never_truncates_the_collection() {
    edge::compat(async move {
        let cluster = TestCluster::builder()
            .rust_nodes(1)
            .with_rust_binary(support::release_binary())
            .build()
            .await
            .unwrap();
        let node = cluster.client(0);
        node.schema_add("type Users { name: String }").unwrap();
        node.query(r#"mutation { add_Users(input: [{name:"Ada"},{name:"Ben"}]) { name } }"#)
            .unwrap();
        let rows = || {
            node.query("{ Users(order: {name: ASC}) { name } }")
                .unwrap()
        };
        let truncate = |args: &[&str]| {
            Command::new(node.binary_path())
                .arg("--rootdir")
                .arg(node.root_path())
                .args([
                    "--url",
                    cluster.api_url(0).trim_start_matches("http://"),
                    "client",
                    "collection",
                    "truncate",
                    "--collection-name",
                    "Users",
                ])
                .args(args)
                .output()
                .unwrap()
        };
        let refused = truncate(&["--filter", ""]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("failed to parse filter:"));
        assert_eq!(rows(), json!({"Users":[{"name":"Ada"},{"name":"Ben"}]}));
        assert!(truncate(&["--filter", r#"{"name":{"_eq":"Ada"}}"#])
            .status
            .success());
        assert_eq!(rows(), json!({"Users":[{"name":"Ben"}]}));
        assert!(truncate(&[]).status.success());
        assert_eq!(rows(), json!({"Users":[]}));
    })
    .await
}
