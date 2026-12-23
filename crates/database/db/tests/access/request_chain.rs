//! The creates one request writes form a chain in the policy's log: each
//! names the create before it, the first the heads the request read, so a
//! request leaves one head however many documents it creates.

use std::sync::Arc;

use db::{AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher};
use identity::Did;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value;

use super::policy_store::{key, signed_by};
use super::relationships::{node, Node};

fn runner(
    node: &Node,
) -> QueryRunner<
    LensedAutoCommitFetcher<storage::RegolithStore>,
    DbTransactionRegistry<storage::RegolithStore>,
> {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(node.db.clone()),
        DbCollectionProvider::new_arc(node.db.clone()),
        Arc::new(DbTransactionRegistry::new(node.db.clone())),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(node.db.clone())))
    .with_acp(node.acp.clone())
}

/// A request creating `count` documents as the holder of key 1.
fn creating(request: usize, count: usize) -> QueryRequest {
    let inputs: Vec<String> = (0..count)
        .map(|at| format!(r#"{{name: "r{request}-d{at}"}}"#))
        .collect();
    let mut query = QueryRequest::new(format!(
        "mutation {{ add_Users(input: [{}]) {{ _docID }} }}",
        inputs.join(", ")
    ));
    query.identity = Some(Did::new(key(1).1).unwrap());
    query.context = signed_by(1);
    query
}

/// The IDs a create request answered, in the order it named them.
fn ids(response: query::QueryResponse) -> Vec<String> {
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data: Value = response.data.unwrap();
    data["add_Users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["_docID"].as_str().unwrap().to_owned())
        .collect()
}

/// Create `count` documents in one request, returning their IDs in order.
async fn create(node: &Node, request: usize, count: usize) -> Vec<String> {
    ids(runner(node).execute(creating(request, count)).await)
}

/// Each create operation's CID and parents, by the document it creates.
async fn creates(node: &Node) -> RapidHashMap<String, (String, Vec<String>)> {
    let mut creates = RapidHashMap::new();
    for info in node
        .db
        .relationship_operations_as(&defra_core::RequestContext::default(), &node.policy)
        .await
        .unwrap()
    {
        if let Some(object) = info.action["Create"]["Object"].as_str() {
            creates.insert(object.to_owned(), (info.cid, info.parents));
        }
    }
    creates
}

/// Every create of `docs` after the first names exactly the one before it.
fn chained(creates: &RapidHashMap<String, (String, Vec<String>)>, docs: &[String]) {
    for pair in docs.windows(2) {
        let (before, _) = &creates[&pair[0]];
        let (_, parents) = &creates[&pair[1]];
        assert_eq!(
            parents,
            &vec![before.clone()],
            "each create names the one before"
        );
    }
}

async fn heads(node: &Node) -> usize {
    node.db
        .relationship_heads(&node.policy, false)
        .await
        .unwrap()
        .len()
}

#[test]
fn a_request_creating_many_documents_leaves_one_head() {
    workers::block_on(async {
        let node = node().await;
        let first = create(&node, 0, 20).await;
        assert_eq!(heads(&node).await, 1);
        let second = create(&node, 1, 20).await;
        assert_eq!(heads(&node).await, 1);
        let creates = creates(&node).await;
        chained(&creates, &first);
        chained(&creates, &second);
        let (last_of_first, _) = &creates[first.last().unwrap()];
        let (_, parents) = &creates[&second[0]];
        assert_eq!(
            parents,
            &vec![last_of_first.clone()],
            "the next request starts on the head the first left"
        );
    })
    .unwrap()
}

#[test]
fn concurrent_requests_leave_at_most_one_head_each() {
    workers::block_on(async {
        let node = node().await;
        let requests: Vec<_> = (0..4).map(|request| create(&node, request, 10)).collect();
        let created = futures::future::join_all(requests).await;
        let left = heads(&node).await;
        assert!((1..=4).contains(&left), "{left} heads after 4 requests");
        let creates = creates(&node).await;
        for docs in &created {
            chained(&creates, docs);
        }
    })
    .unwrap()
}

#[test]
fn a_transactions_second_request_starts_on_its_first_requests_last_create() {
    workers::block_on(async {
        let node = node().await;
        let runner = runner(&node);
        let handle = runner.begin_txn_as(&signed_by(1), false).await.unwrap();
        let first = ids(runner.execute_in_txn(creating(0, 5), &handle).await);
        let second = ids(runner.execute_in_txn(creating(1, 5), &handle).await);
        runner.commit_txn_as(&signed_by(1), &handle).await.unwrap();
        assert_eq!(heads(&node).await, 1);
        let creates = creates(&node).await;
        let all: Vec<String> = first.into_iter().chain(second).collect();
        chained(&creates, &all);
    })
    .unwrap()
}
