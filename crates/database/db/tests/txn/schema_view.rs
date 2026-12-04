//! A statement's variable positions are checked against the schema its
//! transaction sees, not one a later commit published: a transaction that
//! read `Users` before a patch added `age` keeps `Users` without `age`, even
//! after another transaction checked a statement against the patched one.

use std::sync::Arc;

use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryRequest, QueryResponse, QueryRunner, TransactionHandle};
use storage::RegolithStore;

const BY_NAME: &str = "query($n: String) { Users(filter: {name: {_eq: $n}}) { name } }";

const BY_AGE: &str = "query($a: String) { Users(filter: {age: {_eq: $a}}) { name } }";

const MISMATCH: &str = "Variable \"$a\" of type \"String\" used in position expecting type";

async fn run(runner: &dyn QueryExecutor, handle: &TransactionHandle, query: &str) -> QueryResponse {
    let request =
        QueryRequest::new(query).with_variables(serde_json::json!({ "n": "a", "a": "1" }));
    runner.execute_in_txn(request, handle).await
}

fn mismatched(response: &QueryResponse) -> bool {
    response
        .errors
        .iter()
        .any(|error| error.message.contains(MISMATCH))
}

#[test]
fn a_commit_after_the_transaction_began_does_not_reach_its_variable_check() {
    workers::block_on(async {
        let context = RequestContext::default();
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry,
        );

        let before = runner.begin_txn(false).await.unwrap();
        let read = run(&runner, &before, BY_NAME).await;
        assert!(read.errors.is_empty(), "{:?}", read.errors);

        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#,
            None,
        )
        .await
        .unwrap();

        let after = runner.begin_txn(false).await.unwrap();
        let checked = run(&runner, &after, BY_AGE).await;
        assert!(mismatched(&checked), "{:?}", checked.errors);

        let unseen = run(&runner, &before, BY_AGE).await;
        let [error] = unseen.errors.as_slice() else {
            panic!("expected one error, got {:?}", unseen.errors);
        };
        assert_eq!(
            error.message,
            "Argument \"filter\" has invalid value {age: {_eq: $a}}.\nIn field \"age\": Unknown field."
        );

        runner.discard_txn(&after).await.unwrap();
        runner.discard_txn(&before).await.unwrap();
    })
    .unwrap();
}
