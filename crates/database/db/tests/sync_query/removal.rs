//! Removing a query drops its tree.

use storage::corekv::IterOptions;
use storage::stores::prolly_nodes::ProllyNodes;

use super::Node;

/// How many datastore keys start with `prefix`.
async fn keys(node: &Node, prefix: &str) -> usize {
    let txn = node.db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix.as_bytes().to_vec()))
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

#[test]
#[mantra_macros::req_test("defra.sync_query.remove")]
fn a_removed_query_loses_its_tree_and_its_keys() {
    workers::block_on(async {
        let node = Node::open().await;
        for age in 0..40 {
            node.create(&format!("u{age}"), age).await;
        }
        let query = node.add(r#"{"age": {"_gte": 10}}"#).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await.len(), 30);
        let ann = node.create("ann", 50).await;
        assert_eq!(
            keys(&node, "/sqlog/").await,
            2,
            "the log's head and the write's row"
        );
        assert!(keys(&node, "/sqm/").await > 0);

        node.db.remove_sync_query(&query.id).await.unwrap();
        assert!(node.db.list_sync_queries().await.unwrap().is_empty());
        assert_eq!(
            node.db
                .sync_query_status(&query.id)
                .await
                .unwrap_err()
                .to_string(),
            format!("sync query not found: {}", query.id)
        );
        node.update(&ann.doc_id, "age", document::NormalValue::Int(60))
            .await;
        assert_eq!(keys(&node, "/sqlog/").await, 2, "writes no longer note it");

        node.drain().await;
        assert_eq!(
            keys(&node, "/sqlog/").await,
            1,
            "only the log's head is left"
        );
        for prefix in ["/sqm/", "/sqroot/", "/sqfill/"] {
            assert_eq!(keys(&node, prefix).await, 0, "{prefix}");
        }
        let mut marks = ProllyNodes::mark(&*node.store).await.unwrap();
        assert!(marks.is_empty(), "no tree's roots remain");
        let swept = ProllyNodes::reclaim(&*node.store, &mut marks, None, usize::MAX)
            .await
            .unwrap();
        assert!(swept.deleted > 0, "reclaim deletes the tree's nodes");

        for unknown in [query.id.as_str(), "nope"] {
            assert_eq!(
                node.db
                    .remove_sync_query(unknown)
                    .await
                    .unwrap_err()
                    .to_string(),
                format!("sync query not found: {unknown}")
            );
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.remove.collection")]
fn deleting_a_collection_removes_its_queries() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gt": 1}}"#).await;
        node.drain().await;
        node.db.delete_collection(super::USERS).await.unwrap();
        assert!(node.db.list_sync_queries().await.unwrap().is_empty());
        assert!(node.db.sync_query_status(&query.id).await.is_err());
        node.drain().await;
        for prefix in ["/sqm/", "/sqroot/", "/sqfill/"] {
            assert_eq!(keys(&node, prefix).await, 0, "{prefix}");
        }
        assert!(
            ProllyNodes::mark(&*node.store).await.unwrap().is_empty(),
            "no tree's roots remain"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.remove.collection")]
fn a_collection_that_keeps_a_version_keeps_its_queries() {
    workers::block_on(async {
        let node = Node::open().await;
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let query = node.add(r#"{"age": {"_gt": 1}}"#).await;
        node.db.delete_collection(super::USERS).await.unwrap();
        assert_eq!(
            node.db.list_sync_queries().await.unwrap(),
            vec![query.clone()],
            "the older version remains, so the collection and its query do"
        );
        assert!(node.db.sync_query_status(&query.id).await.is_ok());
    })
    .unwrap();
}
