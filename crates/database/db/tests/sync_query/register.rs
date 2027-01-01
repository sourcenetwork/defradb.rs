//! Registering, listing and refusing sync queries.

use std::sync::Arc;

use db::sync_query::{SyncQueryState, MAX_PER_COLLECTION, MAX_PER_NODE};

use super::{filter, Node, USERS};

#[test]
#[mantra_macros::req_test("defra.sync_query.register")]
fn a_registration_returns_the_query_and_refuses_an_unknown_collection() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gt": 20}}"#).await;
        assert_eq!(query.collection, USERS);
        assert_eq!(
            query.collection_id,
            node.db.require_collection(USERS).unwrap().collection_id()
        );
        assert_eq!(query.filter, filter(r#"{"age": {"_gt": 20}}"#));
        assert_eq!(query.state, SyncQueryState::Backfilling);

        let error = node
            .db
            .add_sync_query("Nope", filter("{}"))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "collection 'Nope' not found");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register.id")]
fn two_nodes_give_one_query_the_same_id_whatever_its_key_order() {
    workers::block_on(async {
        let (a, b) = (Node::open().await, Node::open().await);
        let on_a = a
            .add(r#"{"age": {"_gt": 1, "_lt": 9}, "name": {"_ne": "x"}}"#)
            .await;
        let on_b = b
            .add(r#"{"name": {"_ne": "x"}, "age": {"_lt": 9, "_gt": 1}}"#)
            .await;
        assert_eq!(on_a.id, on_b.id);
        assert_eq!(on_a.id.len(), 64);
        assert!(on_a
            .id
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));

        let other = a.add(r#"{"age": {"_gt": 2}}"#).await;
        assert_ne!(other.id, on_a.id, "another filter is another query");

        let scores = "type Scores { value: Float }";
        for node in [&a, &b] {
            node.db
                .add_collection(&defra_core::RequestContext::ambient(), scores)
                .await
                .unwrap();
        }
        let add = |node: &Node, text: &str| {
            let db = Arc::clone(&node.db);
            let filter = filter(text);
            async move { db.add_sync_query("Scores", filter).await.unwrap().id }
        };
        assert_eq!(
            add(&a, r#"{"value": {"_gt": 1, "_lt": 0.0}}"#).await,
            add(&b, r#"{"value": {"_lt": -0.0, "_gt": 1.0}}"#).await,
            "1 and 1.0 are one number, and so are 0.0 and -0.0"
        );
        assert_ne!(
            add(&a, r#"{"value": {"_gt": 1.5}}"#).await,
            add(&a, r#"{"value": {"_gt": 1}}"#).await
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register.again")]
fn registering_twice_returns_the_registered_query() {
    workers::block_on(async {
        let node = Node::open().await;
        node.create("ann", 30).await;
        let first = node.add(r#"{"age": {"_gt": 20}}"#).await;
        node.drain().await;
        let root = node.status(&first.id).await.root;
        assert!(root.is_some());

        let again = node.add(r#"{"age": {"_gt": 20}}"#).await;
        assert_eq!(again.id, first.id);
        assert_eq!(again.state, SyncQueryState::Live, "its current state");
        assert_eq!(node.db.list_sync_queries().await.unwrap().len(), 1);

        node.db.remove_sync_query(&first.id).await.unwrap();
        let fresh = node.add(r#"{"age": {"_gt": 20}}"#).await;
        assert_eq!(fresh.id, first.id);
        assert_eq!(
            fresh.state,
            SyncQueryState::Backfilling,
            "a new tree starts from scratch"
        );
        assert_eq!(node.status(&fresh.id).await.root, None);
        node.drain().await;
        assert_eq!(node.status(&fresh.id).await.root, root);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register.filter")]
fn a_filter_outside_the_supported_shape_is_refused() {
    workers::block_on(async {
        let node = Node::open().await;
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Books { title: String author: Users tags: [String] }",
            )
            .await
            .unwrap();
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Flags { on: Boolean data: JSON }",
            )
            .await
            .unwrap();
        let nested = |levels: usize| {
            (0..levels).fold(r#"{"age": {"_eq": 1}}"#.to_string(), |inner, _| {
                format!(r#"{{"_not": {inner}}}"#)
            })
        };
        let too_deep = nested(50);
        let refusals = [
            (USERS, "[]", "the filter must be an object"),
            (USERS, r#"{"_and": [1]}"#, "the filter must be an object"),
            (USERS, r#"{"_not": "x"}"#, "the filter must be an object"),
            (USERS, r#"{"height": {"_eq": 1}}"#, "unknown field height"),
            (
                "Books",
                r#"{"author": {"_eq": "x"}}"#,
                "field author is not a scalar",
            ),
            (
                "Books",
                r#"{"tags": {"_eq": "x"}}"#,
                "field tags is not a scalar",
            ),
            (
                USERS,
                r#"{"age": 3}"#,
                "field age takes an object of operators",
            ),
            (
                USERS,
                r#"{"age": {"_like": 3}}"#,
                "unsupported operator _like on field age",
            ),
            (
                USERS,
                r#"{"_or": {"age": {"_eq": 1}}}"#,
                "_or takes an array",
            ),
            (USERS, r#"{"_and": {}}"#, "_and takes an array"),
            (USERS, r#"{"age": {"_in": 3}}"#, "_in takes an array"),
            (USERS, r#"{"age": {"_nin": "x"}}"#, "_nin takes an array"),
            (
                USERS,
                r#"{"age": {"_eq": "x"}}"#,
                "the value of _eq on field age does not fit its kind",
            ),
            (
                USERS,
                r#"{"name": {"_in": ["a", 2]}}"#,
                "the value of _in on field name does not fit its kind",
            ),
            (
                "Flags",
                r#"{"on": {"_gt": true}}"#,
                "_gt on field on takes a number or a string",
            ),
            (
                "Flags",
                r#"{"data": {"_lte": "x"}}"#,
                "_lte on field data takes a number or a string",
            ),
            (
                USERS,
                too_deep.as_str(),
                "the filter nests deeper than 49 levels",
            ),
        ];
        for (collection, text, reason) in refusals {
            let error = node
                .db
                .add_sync_query(collection, filter(text))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("invalid sync query filter: {reason}"),
                "{text}"
            );
        }
        node.add(&nested(49)).await;
        for accepted in [
            "{}",
            r#"{"_and": [{"age": {"_gte": 1}}, {"_not": {"name": {"_eq": null}}}]}"#,
            r#"{"_or": [{"age": {"_in": [1, 2]}}, {"name": {"_nin": ["a"]}}]}"#,
        ] {
            node.add(accepted).await;
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register.caps")]
fn a_collection_takes_16_queries_and_a_node_256() {
    workers::block_on(async {
        let node = Node::open().await;
        for limit in 0..MAX_PER_COLLECTION {
            node.add(&format!(r#"{{"age": {{"_gt": {limit}}}}}"#)).await;
        }
        let error = node
            .db
            .add_sync_query(USERS, filter(r#"{"age": {"_gt": 100}}"#))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "too many sync queries on collection Users: at most 16"
        );
        let removed = node.add(r#"{"age": {"_gt": 0}}"#).await;
        assert_eq!(
            removed.state,
            SyncQueryState::Backfilling,
            "an existing query is no new one"
        );
        node.db.remove_sync_query(&removed.id).await.unwrap();
        assert!(
            node.db
                .add_sync_query(USERS, filter(r#"{"age": {"_gt": 100}}"#))
                .await
                .is_err(),
            "a query being removed still counts"
        );
        node.drain().await;
        node.add(r#"{"age": {"_gt": 100}}"#).await;

        for collection in 1..MAX_PER_NODE / MAX_PER_COLLECTION {
            let name = format!("C{collection}");
            node.db
                .add_collection(
                    &defra_core::RequestContext::ambient(),
                    &format!("type {name} {{ n: Int }}"),
                )
                .await
                .unwrap();
            for limit in 0..MAX_PER_COLLECTION {
                node.db
                    .add_sync_query(&name, filter(&format!(r#"{{"n": {{"_gt": {limit}}}}}"#)))
                    .await
                    .unwrap();
            }
        }
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Last { n: Int }",
            )
            .await
            .unwrap();
        let error = node
            .db
            .add_sync_query("Last", filter("{}"))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "too many sync queries on this node: at most 256"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.list")]
fn the_node_lists_its_queries_by_id() {
    workers::block_on(async {
        let node = Node::open().await;
        let mut added = Vec::new();
        for limit in 0..4 {
            added.push(node.add(&format!(r#"{{"age": {{"_gt": {limit}}}}}"#)).await);
        }
        node.db.remove_sync_query(&added[2].id).await.unwrap();
        node.drain().await;
        let removed = added.remove(2);
        added.sort_by(|a, b| a.id.cmp(&b.id));
        for query in &mut added {
            query.state = SyncQueryState::Live;
        }
        let listed = node.db.list_sync_queries().await.unwrap();
        assert_eq!(listed, added);
        assert!(listed.iter().all(|query| query.id != removed.id));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register")]
fn a_view_takes_no_query() {
    workers::block_on(async {
        let node = Node::open().await;
        db::txn::registry::DbTransactionRegistry::new(Arc::clone(&node.db))
            .add_view(
                &defra_core::RequestContext::ambient(),
                "Users { name }",
                "type UserNames { name: String }",
                None,
                query::QueryLimits::default(),
            )
            .await
            .unwrap();
        let error = node
            .db
            .add_sync_query("UserNames", filter("{}"))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "collection 'UserNames' stores no documents of its own: a sync query needs one that does"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.register")]
#[mantra_macros::req_test("defra.dagless.refused")]
fn a_dagless_collection_takes_no_query() {
    workers::block_on(async {
        let node = Node::open().await;
        node.db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Notes @dagless { body: String }",
            )
            .await
            .unwrap();
        let error = node
            .db
            .add_sync_query("Notes", filter("{}"))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "collection Notes is @dagless: it keeps no commit history, which a sync query needs"
        );
        assert!(node.db.list_sync_queries().await.unwrap().is_empty());
    })
    .unwrap();
}
