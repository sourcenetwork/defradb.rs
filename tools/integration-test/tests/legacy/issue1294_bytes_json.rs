//! #1294 — `NormalValue::Bytes` must render as one JSON shape on create and query.
//!
//! A Blob is written as base64 and read as its identity (`hash`, `size`) with
//! its `bytes` in base64: create and query both answer that same object.

use integration_test::TestCluster;

#[nuclei::test]
async fn bytes_create_and_query_return_lowercase_hex() {
    edge::compat(async {
        let cluster = TestCluster::builder().rust_nodes(1).build().await.unwrap();
        let client = cluster.client(0);

        client
            .schema_add("type BlobUser { data: Blob }")
            .expect("schema add");

        let created = client
            .query(r#"mutation { add_BlobUser(input: {data: "AP8="}) { _docID data { hash size bytes } } }"#)
            .expect("create mutation");

        let create_data = &created["add_BlobUser"][0]["data"];
        assert_eq!(
            create_data["hash"],
            "bafkr4iaypdtwp4natrskty5xh76bv4ygjaqjont6hae3xsaagugswjk5ya",
            "create mutation must answer the Blob's identity hash; got {create_data:?}"
        );
        assert_eq!(create_data["size"], 2);
        assert_eq!(create_data["bytes"], "AP8=");

        let queried = client
            .query("query { BlobUser { _docID data { hash size bytes } } }")
            .expect("query");

        let query_data = &queried["BlobUser"][0]["data"];
        assert_eq!(
            query_data, create_data,
            "create and query must agree on the Blob JSON shape"
        );
    })
    .await;
}
