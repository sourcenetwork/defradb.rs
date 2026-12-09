//! A node remembers a query by the exact text of its request and answers the
//! same text again without parsing, checking or planning it, on a node with a
//! transaction registry and on an embedded runner alike.

use std::sync::Arc;

use acp::nac::NodePermission;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher,
    NacConfig, NacManager, NacManagerApi, DB,
};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use identity::Did;
use query::limits::QueryLimits;
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{FilterOrigin, QueryExecutor, QueryRequest, QueryResponse, QueryRunner};
use schema::{
    ChunkSource, CollectionVersion, IndexedFieldDescription, PolicyDescription, QuerySource,
};
use serde_json::Value as JsonValue;
use storage::RegolithStore;

const SDL: &str = "type Item { name: String age: Int }";
const ADD_FIELD: &str =
    r#"[{"op":"add","path":"/Item/Fields/-","value":{"Name":"city","Kind":"String"}}]"#;
const QUERY: &str = "query { Item(filter: {age: {_gt: 3}}, order: {name: ASC}) { name age } }";

type Fetcher = LensedAutoCommitFetcher<RegolithStore>;
type Node = QueryRunner<Fetcher, DbTransactionRegistry<RegolithStore>>;
type Embedded = QueryRunner<Fetcher>;

async fn seeded(docs: i64) -> Arc<DB<RegolithStore>> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let version = db
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap()
        .remove(0);
    let mutator = AutoCommitMutator::new(db.clone());
    for seq in 0..docs {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("n-{seq:02}")))
            .unwrap();
        doc.set("age", NormalValue::Int(seq)).unwrap();
        mutator.create("Item", doc).await.unwrap();
    }
    db
}

fn runtime(config: SagaxConfig) -> Arc<SagaxRuntime> {
    Arc::new(SagaxRuntime::new(config).unwrap())
}

fn node(db: &Arc<DB<RegolithStore>>, runtime: Option<&Arc<SagaxRuntime>>) -> Node {
    node_on(
        db,
        Arc::new(DbTransactionRegistry::new(db.clone())),
        runtime,
    )
}

fn node_on(
    db: &Arc<DB<RegolithStore>>,
    registry: Arc<DbTransactionRegistry<RegolithStore>>,
    runtime: Option<&Arc<SagaxRuntime>>,
) -> Node {
    let node = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
        registry,
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())));
    match runtime {
        Some(runtime) => node.with_sagax(runtime.clone()),
        None => node,
    }
}

fn embedded(db: &Arc<DB<RegolithStore>>, runtime: Option<&Arc<SagaxRuntime>>) -> Embedded {
    let runner = QueryRunner::with_provider(
        LensedAutoCommitFetcher::new(db.clone()),
        DbCollectionProvider::new_arc(db.clone()),
    );
    match runtime {
        Some(runtime) => runner.with_sagax(runtime.clone()),
        None => runner,
    }
}

async fn run(runner: &impl QueryExecutor, text: &str) -> JsonValue {
    let response = runner.execute(QueryRequest::new(text)).await;
    assert!(
        !response.has_errors(),
        "`{text}` errored: {:?}",
        response.errors
    );
    response.data.expect("response data")
}

fn errors_of(response: &QueryResponse) -> String {
    format!("{:?}", response.errors)
}

async fn repeats_are_counted(
    runner: &impl QueryExecutor,
    runtime: &SagaxRuntime,
    plain: &impl QueryExecutor,
) {
    let expected = run(plain, QUERY).await;
    assert_eq!(runtime.stats().repeated, 0);
    let first = run(runner, QUERY).await;
    runtime.drain_all_jobs();
    assert_eq!(first, expected);
    assert_eq!(runtime.stats().repeated, 0, "the first run is not a repeat");
    for repeat in 1..=3u64 {
        assert_eq!(run(runner, QUERY).await, expected);
        assert_eq!(runtime.stats().repeated, repeat);
    }
}

#[test]
fn the_same_text_gives_the_same_answer_and_is_counted() {
    workers::block_on(async {
        let db = seeded(12).await;
        let (on_node, on_embedded) = (
            runtime(SagaxConfig::default()),
            runtime(SagaxConfig::default()),
        );
        repeats_are_counted(&node(&db, Some(&on_node)), &on_node, &node(&db, None)).await;
        repeats_are_counted(
            &embedded(&db, Some(&on_embedded)),
            &on_embedded,
            &embedded(&db, None),
        )
        .await;
    })
    .unwrap();
}

async fn follows_a_change(
    db: &Arc<DB<RegolithStore>>,
    runner: &impl QueryExecutor,
    runtime: &SagaxRuntime,
    change: impl std::future::Future<Output = ()>,
) {
    let _ = db;
    run(runner, QUERY).await;
    runtime.drain_all_jobs();
    run(runner, QUERY).await;
    let before = runtime.stats().repeated;
    assert_eq!(before, 1);
    change.await;
    let after_change = run(runner, QUERY).await;
    runtime.drain_all_jobs();
    assert_eq!(
        runtime.stats().repeated,
        before,
        "the first run after a change is not a repeat"
    );
    assert_eq!(run(runner, QUERY).await, after_change);
    assert_eq!(runtime.stats().repeated, before + 1);
}

#[test]
fn a_schema_change_ends_what_was_remembered() {
    workers::block_on(async {
        for on_node in [true, false] {
            let db = seeded(12).await;
            let rt = runtime(SagaxConfig::default());
            let change = async {
                db.patch_collection(&RequestContext::ambient(), ADD_FIELD, None)
                    .await
                    .unwrap();
            };
            if on_node {
                follows_a_change(&db, &node(&db, Some(&rt)), &rt, change).await;
            } else {
                follows_a_change(&db, &embedded(&db, Some(&rt)), &rt, change).await;
            }
        }
    })
    .unwrap();
}

#[test]
fn an_index_added_later_ends_what_was_remembered() {
    workers::block_on(async {
        let db = seeded(12).await;
        let rt = runtime(SagaxConfig::default());
        let runner = node(&db, Some(&rt));
        let change = async {
            db.create_index_as(
                &RequestContext::ambient(),
                "Item",
                Some("age_idx"),
                vec![IndexedFieldDescription {
                    name: "age".to_owned(),
                    descending: false,
                }],
                false,
                None,
                None,
                true,
            )
            .await
            .unwrap();
        };
        follows_a_change(&db, &runner, &rt, change).await;
    })
    .unwrap();
}

#[test]
fn a_runner_with_other_limits_does_not_use_the_entry() {
    workers::block_on(async {
        let db = seeded(12).await;
        let rt = runtime(SagaxConfig::default());
        let loose = node(&db, Some(&rt));
        let strict = node(&db, Some(&rt)).with_query_limits(QueryLimits {
            max_query_width: 1,
            ..QueryLimits::default()
        });
        run(&loose, QUERY).await;
        rt.drain_all_jobs();
        run(&loose, QUERY).await;
        assert_eq!(rt.stats().repeated, 1);
        for _ in 0..3 {
            let response = strict.execute(QueryRequest::new(QUERY)).await;
            assert!(
                response.has_errors(),
                "the strict runner used the loose entry"
            );
        }
        assert_eq!(rt.stats().repeated, 1);
    })
    .unwrap();
}

#[test]
fn a_request_with_variables_a_name_or_a_version_is_never_a_repeat() {
    workers::block_on(async {
        let db = seeded(12).await;
        let rt = runtime(SagaxConfig::default());
        let runner = node(&db, Some(&rt));
        run(&runner, QUERY).await;
        rt.drain_all_jobs();
        run(&runner, QUERY).await;
        assert_eq!(rt.stats().repeated, 1);

        let mut with_variables = QueryRequest::new(QUERY);
        with_variables.variables = Some(serde_json::json!({}));
        let mut with_name = QueryRequest::new(QUERY);
        with_name.operation_name = Some("Named".to_owned());
        let version = db
            .get_collection("Item")
            .unwrap()
            .unwrap()
            .schema()
            .version_id
            .clone();
        let mut pinned = QueryRequest::new(QUERY);
        pinned.context = RequestContext::ambient().with_collection_version(Some(version));
        for request in [with_variables, with_name, pinned] {
            for _ in 0..2 {
                let _ = runner.execute(request.clone()).await;
            }
        }
        assert_eq!(rt.stats().repeated, 1);
    })
    .unwrap();
}

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn owner() -> Did {
    did("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
}

fn reader() -> Did {
    did("did:key:z6MknSLrJoTcukLrE435hVNQT4JUhbvWLX4kUzqkEStBU8Vi")
}

fn stranger() -> Did {
    did("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR")
}

async fn guarded() -> Arc<DB<RegolithStore>> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let nac: Arc<dyn NacManagerApi> = Arc::new(NacManager::new(
        Arc::new(acp::PersistentZanzibarStore::from_store(store)),
        NacConfig::new().with_enabled(),
    ));
    let version = db
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap()
        .remove(0);
    let mutator = AutoCommitMutator::new(db.clone());
    for seq in 0..8i64 {
        let mut doc = Document::new(version.clone());
        doc.set("name", NormalValue::String(format!("n-{seq:02}")))
            .unwrap();
        doc.set("age", NormalValue::Int(seq)).unwrap();
        mutator.create("Item", doc).await.unwrap();
    }
    nac.initialize(Some(&owner())).await.unwrap();
    nac.add_permission_grant(&owner(), &reader(), NodePermission::CollectionGet)
        .await
        .unwrap();
    db.set_nac_manager(nac);
    db
}

fn as_caller(text: &str, caller: &Did) -> QueryRequest {
    let mut request = QueryRequest::new(text);
    request.identity = Some(caller.clone());
    request
}

#[test]
fn a_remembered_text_is_refused_to_a_caller_node_access_refuses() {
    workers::block_on(async {
        let db = guarded().await;
        let rt = runtime(SagaxConfig::default());
        let runner = node(&db, Some(&rt));
        let fresh = node(&db, None);
        let refusal = fresh.execute(as_caller(QUERY, &stranger())).await;
        assert!(refusal.has_errors(), "the stranger must be refused");

        let first = runner.execute(as_caller(QUERY, &reader())).await;
        assert!(!first.has_errors(), "{:?}", first.errors);
        rt.drain_all_jobs();
        let again = runner.execute(as_caller(QUERY, &reader())).await;
        assert_eq!(again.data, first.data);
        assert_eq!(rt.stats().repeated, 1, "the reader's repeat used the entry");

        for _ in 0..2 {
            let denied = runner.execute(as_caller(QUERY, &stranger())).await;
            assert_eq!(errors_of(&denied), errors_of(&refusal));
            assert_eq!(denied.data, refusal.data);
        }
        assert_eq!(rt.stats().repeated, 1, "a refused caller was answered");
        let after = runner.execute(as_caller(QUERY, &reader())).await;
        assert_eq!(after.data, first.data);
        assert_eq!(rt.stats().repeated, 2);
    })
    .unwrap();
}

fn strict() -> QueryLimits {
    QueryLimits {
        max_query_width: 1,
        ..QueryLimits::default()
    }
}

#[test]
fn a_text_the_entry_does_not_serve_gets_the_usual_answer_for_a_refused_caller() {
    workers::block_on(async {
        let db = guarded().await;
        let rt = runtime(SagaxConfig::default());
        let remembering = node(&db, Some(&rt));
        let strict_node = node(&db, Some(&rt)).with_query_limits(strict());
        let usual = node(&db, Some(&runtime(SagaxConfig::default()))).with_query_limits(strict());
        let expected = usual.execute(as_caller(QUERY, &stranger())).await;
        assert!(expected.has_errors());
        remembering.execute(as_caller(QUERY, &reader())).await;
        rt.drain_all_jobs();
        let again = remembering.execute(as_caller(QUERY, &reader())).await;
        assert!(!again.has_errors(), "{:?}", again.errors);
        assert_eq!(rt.stats().repeated, 1);
        let response = strict_node.execute(as_caller(QUERY, &stranger())).await;
        assert_eq!(errors_of(&response), errors_of(&expected));
        assert_eq!(response.data, expected.data);
        assert_eq!(rt.stats().repeated, 1);

        let rt = runtime(SagaxConfig::default());
        let remembering = embedded(&db, Some(&rt));
        let strict_embedded = embedded(&db, Some(&rt)).with_query_limits(strict());
        let usual =
            embedded(&db, Some(&runtime(SagaxConfig::default()))).with_query_limits(strict());
        let expected = usual.execute(as_caller(QUERY, &stranger())).await;
        remembering.execute(as_caller(QUERY, &reader())).await;
        rt.drain_all_jobs();
        remembering.execute(as_caller(QUERY, &reader())).await;
        assert_eq!(rt.stats().repeated, 1);
        let response = strict_embedded.execute(as_caller(QUERY, &stranger())).await;
        assert_eq!(errors_of(&response), errors_of(&expected));
        assert_eq!(response.data, expected.data);
        assert_eq!(rt.stats().repeated, 1);
    })
    .unwrap();
}

#[test]
fn a_collection_with_a_policy_a_view_or_chunks_is_never_remembered() {
    workers::block_on(async {
        let db = seeded(6).await;
        let base: CollectionVersion =
            (*db.get_collection("Item").unwrap().unwrap().schema()).clone();
        let fetcher = || LensedAutoCommitFetcher::new(db.clone());

        let rt = runtime(SagaxConfig::default());
        let control = QueryRunner::new(fetcher(), vec![base.clone()]).with_sagax(rt.clone());
        run(&control, QUERY).await;
        assert_eq!(rt.remembered_len(), 1, "a plain collection is remembered");

        let mut policy = base.clone();
        policy.policy = Some(PolicyDescription::new("policy", "resource"));
        let mut view = base.clone();
        view.query = Some(QuerySource::new(serde_json::json!({})));
        let mut chunks = base.clone();
        chunks.chunk_of = Some(ChunkSource {
            collection: "Parent".to_owned(),
            field_name: "body".to_owned(),
        });
        for (kind, version) in [("policy", policy), ("view", view), ("chunks", chunks)] {
            let rt = runtime(SagaxConfig::default());
            let runner = QueryRunner::new(fetcher(), vec![version]).with_sagax(rt.clone());
            let outcomes: Vec<String> = {
                let mut seen = Vec::new();
                for _ in 0..3 {
                    let response = runner.execute(QueryRequest::new(QUERY)).await;
                    rt.drain_all_jobs();
                    seen.push(format!("{:?}{:?}", response.data, response.errors));
                }
                seen
            };
            assert!(
                outcomes.windows(2).all(|pair| pair[0] == pair[1]),
                "{kind}: {outcomes:?}"
            );
            assert_eq!(rt.remembered_len(), 0, "{kind} was remembered");
            assert_eq!(rt.stats().repeated, 0, "{kind} was answered as a repeat");
        }
    })
    .unwrap();
}

#[test]
fn an_explicit_transaction_sees_its_own_write_on_a_remembered_text() {
    workers::block_on(async {
        let db = seeded(8).await;
        let rt = runtime(SagaxConfig::default());
        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let runner = node_on(&db, registry.clone(), Some(&rt));
        let plain = node_on(&db, registry, None);
        let before = run(&runner, QUERY).await;
        rt.drain_all_jobs();
        run(&runner, QUERY).await;
        let repeated = rt.stats().repeated;
        assert_eq!(repeated, 1);

        let handle = runner.begin_txn(false).await.unwrap();
        let written = runner
            .execute_in_txn(
                QueryRequest::new(
                    r#"mutation { add_Item(input: {name: "zz-new", age: 99}) { name } }"#,
                ),
                &handle,
            )
            .await;
        assert!(!written.has_errors(), "{:?}", written.errors);
        let inside = runner
            .execute_in_txn(QueryRequest::new(QUERY), &handle)
            .await;
        assert!(!inside.has_errors(), "{:?}", inside.errors);
        let expected = plain
            .execute_in_txn(QueryRequest::new(QUERY), &handle)
            .await;
        assert_eq!(inside.data, expected.data);
        let rows = inside.data.unwrap()["Item"].as_array().unwrap().clone();
        assert!(
            rows.iter().any(|row| row["name"] == "zz-new"),
            "the transaction's own write is missing: {rows:?}"
        );
        assert_ne!(JsonValue::Array(rows), before["Item"]);
        assert_eq!(
            rt.stats().repeated,
            repeated,
            "a transaction run is no repeat"
        );
        runner.discard_txn(&handle).await.unwrap();
        assert_eq!(
            run(&runner, QUERY).await,
            before,
            "the rollback left the entry stale"
        );
    })
    .unwrap();
}

#[test]
fn what_is_remembered_stays_within_its_share_and_forgets_the_oldest() {
    workers::block_on(async {
        let db = seeded(12).await;
        let rt = runtime(SagaxConfig {
            max_memory_bytes: 1 << 20,
            ..SagaxConfig::default()
        });
        assert_eq!(rt.remembered_budget(), (1 << 20) / 16);
        let runner = node(&db, Some(&rt));
        let plain = node(&db, None);
        let texts: Vec<String> = (0..300)
            .map(|n| format!("query {{ Item(filter: {{age: {{_gt: {n}}}}}, order: {{name: ASC}}) {{ name age }} }}"))
            .collect();
        for text in &texts {
            run(&runner, text).await;
            rt.drain_all_jobs();
            assert!(
                rt.remembered_bytes() <= rt.remembered_budget(),
                "{} bytes held of {}",
                rt.remembered_bytes(),
                rt.remembered_budget()
            );
        }
        assert!(rt.remembered_len() >= 1);
        assert!(rt.remembered_len() < texts.len(), "nothing was forgotten");

        let newest = texts.last().unwrap();
        let before = rt.stats().repeated;
        assert_eq!(run(&runner, newest).await, run(&plain, newest).await);
        assert_eq!(rt.stats().repeated, before + 1, "the newest was forgotten");
        let oldest = &texts[0];
        let before = rt.stats().repeated;
        assert_eq!(run(&runner, oldest).await, run(&plain, oldest).await);
        assert_eq!(rt.stats().repeated, before, "the oldest was still held");
    })
    .unwrap();
}

#[test]
fn with_compiled_queries_off_nothing_is_remembered() {
    workers::block_on(async {
        let db = seeded(12).await;
        let rt = runtime(SagaxConfig {
            enable_graphql_cache: false,
            ..SagaxConfig::default()
        });
        assert_eq!(rt.remembered_budget(), 0);
        let runner = node(&db, Some(&rt));
        let expected = run(&node(&db, None), QUERY).await;
        for _ in 0..3 {
            assert_eq!(run(&runner, QUERY).await, expected);
            rt.drain_all_jobs();
        }
        assert_eq!(rt.stats().repeated, 0);
        assert_eq!(rt.remembered_len(), 0);
    })
    .unwrap();
}

#[test]
fn a_client_filter_shape_is_refused_the_same_after_an_internal_run() {
    workers::block_on(async {
        let db = seeded(12).await;
        let candidates = [
            r#"query { Item(filter: {age: {_eq: [1, 2]}}) { name } }"#,
            r#"query { Item(filter: {age: {_in: 5}}) { name } }"#,
            r#"query { Item(filter: {name: {_eq: {a: 1}}}) { name } }"#,
            r#"query { Item(filter: {age: {_eq: "old"}}) { name } }"#,
            r#"query { Item(filter: {age: {_like: 3}}) { name } }"#,
            r#"query { Item(filter: {_and: {age: {_eq: 1}}}) { name } }"#,
        ];
        let mut proven = 0;
        for text in candidates {
            let rt = runtime(SagaxConfig::default());
            let runner = node(&db, Some(&rt));
            let internal = runner
                .execute(QueryRequest::new(text).with_filter_origin(FilterOrigin::CollectionApi))
                .await;
            rt.drain_all_jobs();
            let first = runner.execute(QueryRequest::new(text)).await;
            for _ in 0..3 {
                let again = runner.execute(QueryRequest::new(text)).await;
                assert_eq!(errors_of(&again), errors_of(&first), "{text}");
                assert_eq!(again.data, first.data, "{text}");
            }
            assert_eq!(rt.stats().repeated, 0, "{text}");
            if !internal.has_errors() && first.has_errors() {
                proven += 1;
            }
        }
        assert!(
            proven > 0,
            "no candidate passes the internal path and fails the client path"
        );
    })
    .unwrap();
}
