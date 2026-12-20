//! Materialized views stream their cache rows in bounded pages.

use std::sync::Arc;

use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use integration_test::actions::{AddCollection, AddView, Request};
use integration_test::test_case::{State, TestCase};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde::Serialize;
use serde_json::json;
use storage::corekv::Key;
use storage::keys::datastore::ViewCacheKey;
use storage::RegolithStore;
use testo::prelude::*;

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn materialized_view_filters_orders_and_limits_a_large_cache() {
    let docs = (0..130)
        .map(|score| format!(r#"{{name: "User {score}", score: {score}}}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let mutation = format!("mutation {{ add_User(input: [{docs}]) {{ _docID }} }}");

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: mutation.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name score }".into(),
                sdl: "type UserView @materialized(if: true) { name: String score: Int }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    UserView(
                        filter: {score: {_gte: 120}},
                        order: {score: DESC},
                        limit: 3
                    ) { name score }
                }"#
                .into(),
                expected_data: json!({
                    "UserView": [
                        { "name": "User 129", "score": 129 },
                        { "name": "User 128", "score": 128 },
                        { "name": "User 127", "score": 127 },
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[derive(Clone, Debug, Serialize)]
struct CorruptMaterializedViewCacheRow;

impl Action for CorruptMaterializedViewCacheRow {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(corrupt_materialized_view_cache_row());
    }
}

async fn corrupt_materialized_view_cache_row() {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, "type Source { value: Int }")
        .await
        .unwrap();
    let views = DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &context,
            "Source { value }",
            "type Cached @materialized(if: true) { value: Int }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap();
    let view = &views[0];

    let txn = db.new_txn(false).await.unwrap();
    {
        let datastore = txn.datastore().unwrap();
        datastore
            .set(
                &ViewCacheKey::new(view.root_id, 0).bytes(),
                b"not valid view row",
            )
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();

    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    );
    let response = runner
        .execute(QueryRequest::new("query { Cached { value } }"))
        .await;

    assert!(response.has_errors(), "corrupt cache row was ignored");
    let errors = format!("{:?}", response.errors);
    assert!(
        errors.contains("materialized view 'Cached' cache row 0 could not be decoded"),
        "{errors}"
    );
}

#[test]
#[mantra_macros::req_test("defra.view.query.streaming_cache")]
fn a_corrupt_materialized_view_cache_row_fails_the_query() {
    testo::action::execute::<State, CorruptMaterializedViewCacheRow, CorruptMaterializedViewCacheRow>(
        State::default(),
        &[ActionInstance::Sync(CorruptMaterializedViewCacheRow)],
    );
}
