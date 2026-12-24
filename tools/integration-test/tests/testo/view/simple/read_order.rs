//! A Single view is read from its position keys: a group's items together,
//! and groups in grouping ID order, the same on every node and every read
//! whatever order the writes came in; an `order` argument on the query of
//! the view sorts it as for a collection.

use std::sync::Arc;

use db::{AutoCommitMutator, CollectionSelector, DbCollectionProvider, DbTransactionRegistry, DB};
use defra_core::doc_id::ParsedDocId;
use defra_core::view_block::{GroupKey, GroupingId};
use defra_core::RequestContext;
use document::Document;
use integration_test::actions::{AddCollection, AddDoc, AddView, Request};
use integration_test::test_case::{State, TestCase};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde::Serialize;
use serde_json::{json, Value};
use storage::RegolithStore;
use testo::prelude::*;

const NAMES: [&str; 6] = ["Ann", "Bob", "Cid", "Dee", "Eve", "Fay"];
const USERS: &str = "type User { name: String }";

/// A node that created `names` as users in that order, and a stored Single
/// view over their names.
async fn node(names: &[&str]) -> Arc<DB> {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, USERS).await.unwrap();
    let schema = db.require_collection("User").unwrap().schema_arc();
    let mutator = AutoCommitMutator::new(Arc::clone(&db));
    for name in names {
        let mut doc = Document::new(schema.clone());
        doc.set("name", *name).unwrap();
        mutator.create("User", doc).await.unwrap();
    }
    DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &context,
            "User { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();
    db
}

async fn query(db: &Arc<DB>, request: &str) -> Value {
    let runner = QueryRunner::with_arc_registry_and_provider(
        db::LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    );
    let response = runner.execute(QueryRequest::new(request)).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()
}

/// The view's names, in the order a query of it returns them.
async fn view_order(db: &Arc<DB>) -> Vec<Value> {
    query(db, "query { UserView { name } }").await["UserView"]
        .as_array()
        .unwrap()
        .clone()
}

/// The users' names in the grouping ID order of their documents' groups.
async fn grouping_id_order(db: &Arc<DB>) -> Vec<Value> {
    let users = query(db, "query { User { _docID name } }").await;
    let mut users: Vec<(GroupingId, Value)> = users["User"]
        .as_array()
        .unwrap()
        .iter()
        .map(|user| {
            let doc_id = user["_docID"].as_str().unwrap();
            let doc = *ParsedDocId::from_string(doc_id).unwrap().uuid().as_bytes();
            (
                GroupKey::Source(doc).grouping_id(),
                json!({ "name": user["name"] }),
            )
        })
        .collect();
    users.sort_by_key(|(grouping_id, _)| *grouping_id);
    users.into_iter().map(|(_, name)| name).collect()
}

#[derive(Clone, Debug, Serialize)]
struct SameOrderOnTwoNodes;

impl Action for SameOrderOnTwoNodes {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(same_order_on_two_nodes());
    }
}

async fn same_order_on_two_nodes() {
    let mut reversed = NAMES;
    reversed.reverse();
    let first = node(&NAMES).await;
    let second = node(&reversed).await;

    let order = view_order(&first).await;
    assert_eq!(order.len(), NAMES.len());
    assert_eq!(
        order,
        grouping_id_order(&first).await,
        "groups by grouping ID"
    );
    assert_eq!(view_order(&second).await, order, "the same on both nodes");
    assert_eq!(view_order(&first).await, order, "the same on every read");

    first
        .refresh_views(CollectionSelector::default())
        .await
        .unwrap();
    assert_eq!(view_order(&first).await, order, "the same after a refresh");
}

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
#[mantra_macros::req_test("defra.view.order")]
fn two_nodes_read_a_single_view_in_the_same_order() {
    testo::action::execute::<State, SameOrderOnTwoNodes, SameOrderOnTwoNodes>(
        State::default(),
        &[ActionInstance::Sync(SameOrderOnTwoNodes)],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn an_order_argument_sorts_a_single_view_as_a_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: USERS.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(NAMES.iter().map(|name| json!({ "name": name })).collect()),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name }".into(),
                sdl: "type UserView { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView(order: {name: DESC}) { name } }".into(),
                expected_data: json!({
                    "UserView": NAMES.iter().rev().map(|name| json!({ "name": name })).collect::<Vec<_>>(),
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
