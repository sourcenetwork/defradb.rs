//! The client API's collection and index operations: in the transaction the
//! context carries when it carries one, else on the database.

use std::sync::Arc;

use acp::{LocalDocumentACP, MemoryAcpStore};
use db::{Client, CreateIndex, DbClient, DbTransactionRegistry, Error, DB};
use defra_core::{RequestContext, TxnId};
use query::txn::TransactionRegistry;
use query::QueryLimits;
use schema::IndexedFieldDescription;
use storage::RegolithStore;

async fn client() -> (DbClient, Arc<DbTransactionRegistry>) {
    let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    database
        .add_collection(
            &RequestContext::ambient(),
            "type User { name: String age: Int }",
        )
        .await
        .unwrap();
    let registry = Arc::new(DbTransactionRegistry::new(database));
    let client = DbClient::new(
        Arc::clone(&registry),
        Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()))),
        QueryLimits::default(),
    );
    (client, registry)
}

fn index_on<'a>(field: &str, name: Option<&str>) -> CreateIndex<'a> {
    CreateIndex {
        collection: "User",
        name: name.map(str::to_owned),
        fields: vec![IndexedFieldDescription {
            name: field.to_owned(),
            descending: true,
        }],
        unique: false,
        vector: None,
        fulltext: None,
        build_in_background: false,
    }
}

#[test]
fn an_index_is_created_listed_and_dropped_outside_a_transaction() {
    workers::block_on(async {
        let (client, _) = client().await;
        let context = RequestContext::ambient();

        let created = client
            .create_index(&context, index_on("name", Some("by_name")))
            .await
            .unwrap();
        assert_eq!(created.name, "by_name");
        assert!(created.fields[0].descending, "the direction is kept");

        let listings = client.list_indexes(&context, Some("User")).await.unwrap();
        assert_eq!(listings.len(), 1);
        assert_eq!(listings[0].collection_name, "User");
        assert!(listings[0]
            .indexes
            .iter()
            .any(|(index, _)| index.name == "by_name"));
        let everywhere = client.list_indexes(&context, None).await.unwrap();
        assert!(everywhere
            .iter()
            .any(|listing| listing.collection_name == "User"));

        client
            .delete_index(&context, "User", "by_name")
            .await
            .unwrap();
        let listings = client.list_indexes(&context, Some("User")).await.unwrap();
        assert!(listings[0].indexes.is_empty());
    })
    .unwrap();
}

#[test]
fn an_index_created_in_a_transaction_is_seen_there_until_it_commits() {
    workers::block_on(async {
        let (client, registry) = client().await;
        let outside = RequestContext::ambient();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let inside = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));

        client
            .create_index(&inside, index_on("age", Some("by_age")))
            .await
            .unwrap();

        let seen = client.list_indexes(&inside, Some("User")).await.unwrap();
        assert!(seen[0]
            .indexes
            .iter()
            .any(|(index, _)| index.name == "by_age"));
        let elsewhere = client.list_indexes(&outside, Some("User")).await.unwrap();
        assert!(
            elsewhere[0].indexes.is_empty(),
            "uncommitted work is private"
        );

        client
            .delete_index(&inside, "User", "by_age")
            .await
            .unwrap();
        let seen = client.list_indexes(&inside, Some("User")).await.unwrap();
        assert!(seen[0].indexes.is_empty());
        registry.discard_as(&outside, &handle).await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_request_the_core_refuses_in_a_transaction_is_refused_as_outside_one() {
    workers::block_on(async {
        let (client, registry) = client().await;
        let outside = RequestContext::ambient();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let inside = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));

        let mut both = index_on("name", None);
        both.unique = true;
        both.vector = Some(schema::VectorIndexDescription {
            dimensions: 3,
            ..Default::default()
        });
        let in_txn = client
            .create_index(&inside, both.clone())
            .await
            .unwrap_err();
        let outside_txn = client.create_index(&outside, both).await.unwrap_err();
        assert_eq!(in_txn.to_string(), outside_txn.to_string());

        let all = client.list_indexes(&inside, None).await.unwrap();
        assert!(all.iter().all(|listing| listing.indexes.is_empty()));
        registry.discard_as(&outside, &handle).await.unwrap();
    })
    .unwrap();
}

#[test]
fn collections_are_checked_and_deleted_through_the_client() {
    workers::block_on(async {
        let (client, registry) = client().await;
        let context = RequestContext::ambient();
        assert!(client.has_collection(&context, "User").await.unwrap());
        assert!(!client.has_collection(&context, "Nobody").await.unwrap());
        assert!(client.list_actions(&context).await.unwrap().is_empty());

        client
            .delete_collections(&context, vec!["User".to_owned()], false)
            .await
            .unwrap();
        assert!(!client.has_collection(&context, "User").await.unwrap());

        let handle = registry.begin_as(&context, false).await.unwrap();
        let inside = context
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));
        let pruned = client.prune_history(&inside, "User").await.unwrap_err();
        assert!(
            matches!(pruned, Error::HistoryPruneInTransaction),
            "{pruned:?}"
        );
        registry.discard_as(&context, &handle).await.unwrap();
    })
    .unwrap();
}
