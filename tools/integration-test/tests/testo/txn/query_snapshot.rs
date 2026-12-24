use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use integration_test::actions::{AddCollection, Request, TxnBegin, TxnDiscard};
use integration_test::test_case::TestCase;
use query::txn::{txn_job, TransactionRegistry};
use query::{QueryExecutor, QueryRequest, QueryRunner, StaticCollectionProvider};
use serde_json::json;
use storage::corekv::{
    Key, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn, Store,
};
use storage::keys::systemstore::CollectionNameKey;
use storage::namespace::Namespace;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn read_only_transactions_hide_later_collection_definitions() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            TxnBegin {
                read_only: true,
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { first: Users { name } second: Users { name } }".into(),
                expected_data: json!({"first": [], "second": []}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                txn: Some(0),
                expected_error: Some(r#"Cannot query field "Users" on type "Query"."#.into()),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn read_only_catalog_enumeration_and_version_lookup_use_the_snapshot() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        let earlier = db
            .add_collection(&context, "type Earlier { name: String }")
            .await
            .unwrap();
        let registry = DbTransactionRegistry::new(db.clone());
        let handle = registry.begin(true).await.unwrap();
        let later = db
            .add_collection(&context, "type Later { name: String }")
            .await
            .unwrap();
        let earlier_id = earlier[0].version_id.clone();
        let later_id = later[0].version_id.clone();
        let (names, earlier, later) = registry
            .run(
                &handle,
                None,
                txn_job(move |turn| {
                    Box::pin(async move {
                        let provider = turn.context().unwrap().collection_provider().unwrap();
                        (
                            provider.list_collections().await,
                            provider.get_collection_by_version_id(&earlier_id).await,
                            provider.get_collection_by_version_id(&later_id).await,
                        )
                    })
                }),
            )
            .await
            .unwrap();
        registry.discard(&handle).await.unwrap();
        let names = names.unwrap();
        assert!(names.iter().any(|name| name == "Earlier"), "{names:?}");
        assert!(!names.iter().any(|name| name == "Later"), "{names:?}");
        assert_eq!(earlier.unwrap().unwrap().name, "Earlier");
        assert!(later.unwrap().is_none());
    })
    .unwrap();
}

async fn users_before_email(db: &Arc<DB>) -> schema::CollectionVersion {
    let context = RequestContext::ambient();
    let original = db
        .add_collection(&context, "type Users { name: String }")
        .await
        .unwrap()
        .remove(0);
    db.patch_collection(
        &context,
        r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
        None,
    )
    .await
    .unwrap();
    original
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn transactional_schema_lookup_honors_the_request_version() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        let original = users_before_email(&db).await;
        let runner = QueryRunner::with_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            DbTransactionRegistry::new(db),
        );
        let selected = context
            .clone()
            .with_collection_version(Some(original.version_id.clone()));
        for readonly in [true, false] {
            let handle = runner.begin_txn(readonly).await.unwrap();
            let active = runner.collections_in_txn(context.clone(), &handle).unwrap();
            let pinned = runner
                .collections_in_txn(selected.clone(), &handle)
                .unwrap();
            let current = active.get_collection("Users").await.unwrap().unwrap();
            assert_ne!(current.version_id, original.version_id);
            assert!(current.field_by_name("email").is_some());

            let by_name = pinned.get_collection("Users").await.unwrap().unwrap();
            assert_eq!(by_name.version_id, original.version_id);
            assert!(by_name.field_by_name("email").is_none());
            assert_eq!(
                active
                    .get_collection("Users")
                    .await
                    .unwrap()
                    .unwrap()
                    .version_id,
                current.version_id
            );

            let by_id = pinned
                .get_collection_by_collection_id(&original.collection_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(by_id.version_id, original.version_id);
            let query = QueryRequest::new("query { Users { email } }");
            let response = runner.execute_in_txn(query.clone(), &handle).await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let mut old_query = query;
            old_query.context = selected.clone();
            let refused = runner.execute_in_txn(old_query, &handle).await;
            assert_eq!(
                refused.errors[0].message,
                r#"Cannot query field "email" on type "Users"."#
            );

            let missing = context
                .clone()
                .with_collection_version(Some("missing".into()));
            let unknown = runner.collections_in_txn(missing, &handle).unwrap();
            assert_eq!(
                unknown
                    .get_collection("Users")
                    .await
                    .unwrap_err()
                    .to_string(),
                "collection version 'missing' not found"
            );
            assert_eq!(
                active
                    .get_collection("Users")
                    .await
                    .unwrap()
                    .unwrap()
                    .version_id,
                current.version_id
            );
            runner.discard_txn(&handle).await.unwrap();
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn a_timed_out_query_leaves_no_version_selected() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let original = users_before_email(&db).await;
        let planned = Arc::new(AtomicBool::new(false));
        let runner = QueryRunner::with_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            DbTransactionRegistry::new(db),
        )
        .with_query_timeout(1)
        .with_plan_ready(Arc::new({
            let planned = planned.clone();
            move || {
                // Only the registry's deadline can end this pinned turn.
                planned.store(true, Ordering::Relaxed);
                Box::pin(std::future::pending())
            }
        }));
        let handle = runner.begin_txn(true).await.unwrap();
        let context = RequestContext::ambient();
        let query = QueryRequest::new("query { Users { name } }").with_context(
            context
                .clone()
                .with_collection_version(Some(original.version_id)),
        );
        let response = runner.execute_in_txn(query, &handle).await;
        assert!(planned.load(Ordering::Relaxed), "{:?}", response.errors);
        assert!(response.errors[0]
            .message
            .contains("query execution timed out after 1 second;"));

        let active = runner.collections_in_txn(context, &handle).unwrap();
        let users = active.get_collection("Users").await.unwrap().unwrap();
        assert!(
            users.field_by_name("email").is_some(),
            "{}",
            users.version_id
        );
        runner.discard_txn(&handle).await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn selected_metadata_carries_the_policy_of_its_snapshot() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let policies = Arc::new(acp::PersistentZanzibarStore::from_store(store));
        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(policies)));
        let context = RequestContext::default().with_identity(Some(
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".to_owned(),
        ));
        let original = db
            .add_collection(&context, r#"type Users @governed(root: "pinned-users-root") { name: String }"#)
            .await
            .unwrap()
            .remove(0);
        let runner = QueryRunner::with_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            DbTransactionRegistry::new(db.clone()),
        );
        let before = runner.begin_txn_as(&context, true).await.unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();
        let after = runner.begin_txn_as(&context, true).await.unwrap();
        let bound = db.query_schema("Users").unwrap();
        assert!(original.policy.is_none() && bound.policy.is_some());
        let selected = context.clone().with_collection_version(Some(original.version_id.clone()));
        for (handle, expected) in [(before, &original.policy), (after, &bound.policy)] {
            let provider = runner.collections_in_txn(selected.clone(), &handle).unwrap();
            let by_name = provider.get_collection("Users").await.unwrap().unwrap();
            let by_id = provider
                .get_collection_by_collection_id(&original.collection_id)
                .await
                .unwrap()
                .unwrap();
            for schema in [by_name, by_id] {
                assert_eq!(schema.version_id, original.version_id);
                assert_eq!(&schema.policy, expected);
            }
            runner.discard_txn_as(&context, &handle).await.unwrap();
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn selected_version_sees_a_patch_only_inside_its_transaction() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db),
            registry.clone(),
        );
        let handle = runner.begin_txn(false).await.unwrap();
        registry
            .patch_collection_in_txn_as(
                &context,
                handle.as_str(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let active = runner.collections_in_txn(context.clone(), &handle).unwrap();
        let staged = active.get_collection("Users").await.unwrap().unwrap();
        assert!(staged.field_by_name("email").is_some());
        let selected = context.with_collection_version(Some(staged.version_id.clone()));
        let pinned = runner.collections_in_txn(selected.clone(), &handle).unwrap();
        let schema = pinned.get_collection("Users").await.unwrap().unwrap();
        assert_eq!(schema.version_id, staged.version_id);
        let mut query = QueryRequest::new("query { Users { email } }");
        query.context = selected.clone();
        let response = runner.execute_in_txn(query, &handle).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        runner.discard_txn(&handle).await.unwrap();

        let fresh = runner.begin_txn(false).await.unwrap();
        let absent = runner.collections_in_txn(selected, &fresh).unwrap();
        assert_eq!(
            absent.get_collection("Users").await.unwrap_err().to_string(),
            format!("collection version '{}' not found", staged.version_id)
        );
        runner.discard_txn(&fresh).await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn autocommit_validates_against_its_read_turn() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let stale_catalog = Arc::new(StaticCollectionProvider::new(Vec::new()));
        let runner = QueryRunner::with_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            stale_catalog,
            DbTransactionRegistry::new(db.clone()),
        );
        db.add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap();

        let response = runner
            .execute(QueryRequest::new("query { Users { name } }"))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(response.data.unwrap(), json!({"Users": []}));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn autocommit_reads_inline_collection_definitions() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let definitions = db
            .add_collection(&RequestContext::ambient(), "type Users { name: String }")
            .await
            .unwrap();
        let runner = QueryRunner::with_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            DbTransactionRegistry::new(db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())));
        let seeded = runner
            .execute(QueryRequest::new(
                r#"mutation { add_Users(input: {name: "before"}) { name } }"#,
            ))
            .await;
        assert!(seeded.errors.is_empty(), "{:?}", seeded.errors);

        let mut key = vec![Namespace::Systemstore.prefix()];
        key.extend(CollectionNameKey::new("Users").bytes());
        db.store()
            .transact_retry(
                db.options().retry_options(),
                Box::new(InlineDefinition {
                    key,
                    bytes: serde_json::to_vec(&definitions[0]).unwrap(),
                }),
            )
            .await
            .unwrap();

        let response = runner
            .execute(QueryRequest::new("query { Users { name } }"))
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            response.data.unwrap(),
            json!({"Users": [{"name": "before"}]})
        );
    })
    .unwrap();
}

struct InlineDefinition {
    key: Vec<u8>,
    bytes: Vec<u8>,
}

impl RetryAttemptFn for InlineDefinition {
    fn run<'attempt>(
        &'attempt mut self,
        txn: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            txn.set(&self.key, &self.bytes).await?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.txn.query-snapshot")]
fn a_commit_after_planning_is_invisible_to_every_scan() {
    workers::block_on(async {
        for explain in [false, true] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(
                &RequestContext::ambient(),
                r#"type Item { kind: Int @index(name: "by_kind") name: String }"#,
            )
            .await
            .unwrap();
            let runner = QueryRunner::with_registry_and_provider(
                LensedAutoCommitFetcher::new(db.clone()),
                DbCollectionProvider::new_arc(db.clone()),
                DbTransactionRegistry::new(db.clone()),
            )
            .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())));
            let seeded = runner
                .execute(QueryRequest::new(
                    r#"mutation { add_Item(input: {kind: 1, name: "before"}) { name } }"#,
                ))
                .await;
            assert!(seeded.errors.is_empty(), "{:?}", seeded.errors);

            let committed = Arc::new(AtomicBool::new(false));
            let paused = runner.clone().with_plan_ready(Arc::new({
                let writer = runner.clone();
                let committed = committed.clone();
                move || {
                    let writer = writer.clone();
                    let committed = committed.clone();
                    let db = db.clone();
                    Box::pin(async move {
                        if !committed.load(Ordering::Relaxed) {
                            let write = writer.execute(QueryRequest::new(
                                r#"mutation { add_Item(input: {kind: 1, name: "after"}) { name } }"#,
                            )).await;
                            assert!(write.errors.is_empty(), "{:?}", write.errors);
                            db.drop_index("Item", "by_kind").await.unwrap();
                            committed.store(true, Ordering::Relaxed);
                        }
                    })
                }
            }));

            let fields = "{ first: Item(filter: {kind: {_eq: 1}}) { name }\n\
                           second: Item(filter: {kind: {_eq: 1}}) { name } }";
            let directive = if explain { " @explain(type: execute)" } else { "" };
            let response = paused
                .execute(QueryRequest::new(format!("query{directive} {fields}")))
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert!(committed.load(Ordering::Relaxed));
            let data = response.data.unwrap();
            if explain {
                assert_eq!(data["explain"]["executionSuccess"], true, "{data}");
                let operations = data["explain"]["operationNode"].as_array().unwrap();
                assert_eq!(operations.len(), 2);
                for operation in operations {
                    let scan = &operation["selectTopNode"]["selectNode"]["scanNode"];
                    assert_eq!(scan["docFetches"], 1, "{data}");
                    assert_eq!(scan["indexFetches"], 1, "{data}");
                }
            } else {
                assert_eq!(data, json!({"first": [{"name": "before"}], "second": [{"name": "before"}]}));
            }

            let current = runner.execute(QueryRequest::new(
                "query { Item(filter: {kind: {_eq: 1}}, order: {name: ASC}) { name } }",
            )).await;
            assert!(current.errors.is_empty(), "{:?}", current.errors);
            assert_eq!(current.data.unwrap(), json!({"Item": [{"name": "after"}, {"name": "before"}]}));
        }
    })
    .unwrap();
}
