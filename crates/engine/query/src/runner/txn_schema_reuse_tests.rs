//! A transaction's statements check their variable positions against the
//! schema of what the transaction sees. A view it already built a schema for
//! is served that schema again; a view its own schema change altered is
//! built anew.

use std::sync::Arc;

use async_trait::async_trait;
use kovan::Atom;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};

use crate::error::Result;
use crate::executor::{QueryRequest, QueryResponse};
use crate::fetcher::{CollectionProvider, DocFetcher};
use crate::prepared::PreparedInputMemo;
use crate::runner::turn::Turned;
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;
use crate::txn::{SharedTurn, TransactionContext};

const QUERY: &str = "query($v: Int) { Users(filter: {age: {_eq: $v}}) { name } }";

const MISMATCH: &str = "Variable \"$v\" of type \"Int\" used in position expecting type";

fn users(age: ScalarKind) -> CollectionVersion {
    CollectionVersion::new(
        "Users",
        format!("users-{age:?}"),
        "users",
        vec![
            FieldDescription::new(
                "1",
                "name",
                FieldKind::Scalar(ScalarKind::NillableString),
                CType::LwwRegister,
            ),
            FieldDescription::new("2", "age", FieldKind::Scalar(age), CType::LwwRegister),
        ],
    )
}

/// A transaction's collections: no epoch, and replaceable, as a schema
/// change the transaction stages replaces them.
struct TxnView {
    collections: Atom<Vec<Arc<CollectionVersion>>>,
}

impl TxnView {
    fn new(collection: CollectionVersion) -> Arc<Self> {
        Arc::new(Self {
            collections: Atom::new(vec![Arc::new(collection)]),
        })
    }

    fn stage(&self, collection: CollectionVersion) {
        self.collections.store(vec![Arc::new(collection)]);
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for TxnView {
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(self
            .collections
            .load()
            .iter()
            .find(|collection| collection.name == name)
            .cloned())
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        Ok(self
            .collections
            .load()
            .iter()
            .map(|collection| collection.name.clone())
            .collect())
    }
}

struct Txn(Arc<TxnView>);

impl TransactionContext for Txn {
    fn id(&self) -> &str {
        "txn"
    }

    fn is_readonly(&self) -> bool {
        false
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        Arc::new(MockFetcher::new())
    }

    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        Some(self.0.clone())
    }
}

async fn statement(runner: &QueryRunner<MockFetcher>, turn: &mut SharedTurn) -> QueryResponse {
    let request = QueryRequest::new(QUERY).with_variables(serde_json::json!({ "v": 1 }));
    match runner
        .run_turn(turn, request, PreparedInputMemo::default(), None)
        .await
    {
        Turned::Done(response) => response,
        Turned::NeedsInput(..) => panic!("a query needs no input"),
    }
}

fn mismatched(response: &QueryResponse) -> bool {
    response
        .errors
        .iter()
        .any(|error| error.message.contains(MISMATCH))
}

#[test]
fn statements_of_an_unchanged_view_build_the_schema_once() {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), Vec::new());
        let mut turn = SharedTurn(Arc::new(Txn(TxnView::new(users(ScalarKind::NillableInt)))));

        for _ in 0..3 {
            let response = statement(&runner, &mut turn).await;
            assert!(!mismatched(&response), "{:?}", response.errors);
        }
        assert_eq!(runner.introspection_build_count(), 1);
    })
    .unwrap()
}

#[test]
fn a_schema_change_in_the_transaction_reaches_its_next_check() {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), Vec::new());
        let view = TxnView::new(users(ScalarKind::NillableInt));
        let mut turn = SharedTurn(Arc::new(Txn(view.clone())));

        let before = statement(&runner, &mut turn).await;
        assert!(!mismatched(&before), "{:?}", before.errors);

        view.stage(users(ScalarKind::NillableString));
        let after = statement(&runner, &mut turn).await;
        assert!(mismatched(&after), "{:?}", after.errors);
        assert_eq!(runner.introspection_build_count(), 2);
    })
    .unwrap()
}
