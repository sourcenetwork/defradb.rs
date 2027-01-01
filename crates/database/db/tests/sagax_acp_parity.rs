//! End-to-end Volcano vs `sagax` parity tests and scale benchmarks for collections
//! under an Access Control Policy (`sourcenetwork/sagax#6`).

use std::sync::Arc;
use std::time::Instant;

use acp::{DocumentACP, PersistentZanzibarStore, ZanzibarDocumentACP};
use db::{
    AutoCommitFetcher, AutoCommitMutator, DacPolicies, DbCollectionProvider, DbTransactionRegistry,
    LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use identity::Did;
use query::mutator::DocMutator;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use sagax::CompilePolicy;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use storage::RegolithStore;

const POLICY_YAML: &str = r#"
name: Sagax Parity Policy
resources:
  - name: users
    relations:
      - name: reader
        types:
          - actor
      - name: updater
        types:
          - actor
      - name: deleter
        types:
          - actor
    permissions:
      - name: read
        expr: reader + updater + deleter
      - name: update
        expr: updater
      - name: delete
        expr: deleter
"#;

fn alice() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn bob() -> Did {
    Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap()
}

fn carol() -> Did {
    Did::new("did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG").unwrap()
}

fn dave() -> Did {
    Did::new("did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH").unwrap()
}

async fn setup_policied_db() -> (Arc<DB>, Arc<ZanzibarDocumentACP>, String, CollectionVersion) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
    let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store));
    db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
    let acp = Arc::new(ZanzibarDocumentACP::new(zanzibar));
    db.set_document_acp(acp.clone());

    let policy_id = db
        .add_dac_policy_as(
            &RequestContext::ambient().with_identity(Some(alice().to_string())),
            POLICY_YAML,
        )
        .await
        .unwrap();

    let sdl = format!(
        r#"
        type User @policy(id: "{policy_id}", resource: "users")
                  @index(name: "age_idx", includes: [{{field: "age"}}]) {{
            name: String
            age: Int
            tier: String
        }}
        "#
    );
    let version = db
        .add_collection(
            &RequestContext::ambient().with_identity(Some(alice().to_string())),
            &sdl,
        )
        .await
        .unwrap()
        .remove(0);
    assert!(version.policy.is_some());
    (db, acp, policy_id, version)
}

#[allow(clippy::too_many_arguments)]
async fn create_doc(
    db: &Arc<DB>,
    acp: &Arc<ZanzibarDocumentACP>,
    policy_id: &str,
    version: &CollectionVersion,
    owner: Option<&Did>,
    name: &str,
    age: i64,
    tier: &str,
) -> String {
    let mut doc = Document::new(version.clone());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();
    doc.set("tier", NormalValue::String(tier.to_owned()))
        .unwrap();
    let res = AutoCommitMutator::new(db.clone())
        .create("User", doc)
        .await
        .unwrap();
    let doc_id = res.doc_id.to_string();
    if let Some(owner_did) = owner {
        acp.register_doc_object(owner_did, policy_id, "users", &doc_id, &[])
            .await
            .unwrap();
    }
    doc_id
}

async fn run_as(
    runner: &QueryRunner,
    gql: &str,
    identity: Option<Did>,
    dac_bypass: bool,
) -> JsonValue {
    let mut req = QueryRequest::new(gql);
    req.identity = identity;
    req.context = RequestContext::ambient().with_dac_bypass(dac_bypass);
    let resp = runner.execute(req).await;
    assert!(!resp.has_errors(), "`{gql}` errored: {:?}", resp.errors);
    resp.data.expect("response data")
}

#[test]
fn sagax_acp_full_parity_across_callers_filters_order_limit_aggregates_and_indexes() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;

        // Seed 30 documents with mixed visibility patterns:
        // - 0..6:   owned by Alice only (hidden from Bob, Carol, Dave, Anonymous)
        // - 6..12:  owned by Alice, shared `reader` with Bob
        // - 12..18: owned by Alice, shared `updater` with Carol (update implies read!)
        // - 18..24: owned by Bob only
        // - 24..27: public (unregistered — readable by everyone including Anonymous)
        // - 27..30: owned by Alice, shared wildcard `*` `reader` (readable by Anonymous!)
        for i in 0..30i64 {
            let tier = match i % 3 {
                0 => "gold",
                1 => "silver",
                _ => "bronze",
            };
            let name = format!("user-{i:02}");
            let age = 10 + i * 2;
            match i {
                0..6 => {
                    create_doc(&db, &acp, &policy_id, &version, Some(&alice()), &name, age, tier)
                        .await;
                }
                6..12 => {
                    let id = create_doc(
                        &db,
                        &acp,
                        &policy_id,
                        &version,
                        Some(&alice()),
                        &name,
                        age,
                        tier,
                    )
                    .await;
                    acp.add_actor_relationship(
                        &alice(),
                        &bob(),
                        &policy_id,
                        "users",
                        &id,
                        "reader",
                        &[],
                    )
                    .await
                    .unwrap();
                }
                12..18 => {
                    let id = create_doc(
                        &db,
                        &acp,
                        &policy_id,
                        &version,
                        Some(&alice()),
                        &name,
                        age,
                        tier,
                    )
                    .await;
                    acp.add_actor_relationship(
                        &alice(),
                        &carol(),
                        &policy_id,
                        "users",
                        &id,
                        "updater",
                        &[],
                    )
                    .await
                    .unwrap();
                }
                18..24 => {
                    create_doc(&db, &acp, &policy_id, &version, Some(&bob()), &name, age, tier)
                        .await;
                }
                24..27 => {
                    create_doc(&db, &acp, &policy_id, &version, None, &name, age, tier).await;
                }
                _ => {
                    let id = create_doc(
                        &db,
                        &acp,
                        &policy_id,
                        &version,
                        Some(&alice()),
                        &name,
                        age,
                        tier,
                    )
                    .await;
                    acp.add_actor_relationship(
                        &alice(),
                        &Did::wildcard(),
                        &policy_id,
                        "users",
                        &id,
                        "reader",
                        &[],
                    )
                    .await
                    .unwrap();
                }
            }
        }

        let volcano = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone());

        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let sagax = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        let queries = [
            // Full scan with _docID (LateResolve) + ordering
            "query { User(order: {age: ASC}) { _docID name age tier } }",
            // No filter, no order, LIMIT + OFFSET across hidden leading rows (tests limit_hint safety!)
            "query { User(limit: 4, offset: 2) { _docID name age } }",
            // Selective filter + order + limit + offset (exercises post-filter AccessGate)
            "query { User(filter: {age: {_gte: 20}}, order: {age: DESC}, limit: 5, offset: 1) { _docID name age } }",
            // Indexed range filter + index order + limit + offset
            "query { User(filter: {age: {_gt: 15}}, order: {age: ASC}, limit: 4, offset: 2) { name age } }",
            // Grouped aggregates over visible subset only
            "query { User(groupBy: [tier], order: {tier: ASC}) { tier _count: COUNT(GROUP: {}) _sum: SUM(GROUP: {field: age}) } }",
            // Top-level aggregates
            "query { COUNT(User: {}) }",
            "query { SUM(User: {field: age}) }",
            "query { AVG(User: {field: age}) }",
            "query { MIN(User: {field: age}) }",
            "query { MAX(User: {field: age}) }",
            // Filtered top-level aggregate matching only hidden docs for Dave/Anonymous
            "query { COUNT(User: {filter: {age: {_lt: 20}}}) }",
            "query { SUM(User: {filter: {age: {_lt: 20}}, field: age}) }",
        ];

        let callers: [(&str, Option<Did>, bool); 6] = [
            ("alice", Some(alice()), false),
            ("bob", Some(bob()), false),
            ("carol", Some(carol()), false),
            ("dave", Some(dave()), false),
            ("anon", None, false),
            ("dave-bypass", Some(dave()), true),
        ];

        for q in queries {
            for (label, id, bypass) in &callers {
                let before = rt.stats().answered;
                let expected = run_as(&volcano, q, id.clone(), *bypass).await;
                let actual = run_as(&sagax, q, id.clone(), *bypass).await;
                assert_eq!(
                    actual, expected,
                    "parity mismatch for caller={label} query={q}"
                );
                assert_eq!(
                    rt.stats().answered,
                    before + 1,
                    "query must be answered by sagax (not Volcano) for caller={label} query={q}"
                );
            }
        }

        // Verify identity-independent plan sharing: 12 distinct query shapes across 6 callers
        // (72 executions) must prepare at most 12 plans, NOT 72!
        rt.drain_all_jobs();
        let stats = rt.stats();
        assert_eq!(stats.answered, (queries.len() * callers.len()) as u64);
        assert!(
            stats.prepared <= queries.len() as u64,
            "compiled plans must be shared across all identities (prepared={}, shapes={})",
            stats.prepared,
            queries.len()
        );

        // Verify remembered-query cache returns caller-specific authorized rows across callers!
        let repeated_before = rt.stats().repeated;
        let q = "query { User(order: {age: ASC}) { name age } }";
        let _ = run_as(&sagax, q, Some(alice()), false).await;
        let alice_rows = run_as(&sagax, q, Some(alice()), false).await;
        let bob_rows = run_as(&sagax, q, Some(bob()), false).await;
        let anon_rows = run_as(&sagax, q, None, false).await;
        assert_eq!(alice_rows, run_as(&volcano, q, Some(alice()), false).await);
        assert_eq!(bob_rows, run_as(&volcano, q, Some(bob()), false).await);
        assert_eq!(anon_rows, run_as(&volcano, q, None, false).await);
        assert_ne!(alice_rows, bob_rows);
        assert_ne!(bob_rows, anon_rows);
        assert!(
            rt.stats().repeated > repeated_before,
            "remembered query cache should serve policied queries across callers"
        );
    })
    .unwrap();
}

#[test]
fn sagax_acp_branchable_collection_parity() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store));
        db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
        let acp = Arc::new(ZanzibarDocumentACP::new(zanzibar));
        db.set_document_acp(acp.clone());

        let policy_id = db
            .add_dac_policy_as(
                &RequestContext::ambient().with_identity(Some(alice().to_string())),
                POLICY_YAML,
            )
            .await
            .unwrap();

        let sdl = format!(
            r#"
            type BranchUser @branchable @policy(id: "{policy_id}", resource: "users") {{
                name: String
                age: Int
            }}
            "#
        );
        let version = db
            .add_collection(
                &RequestContext::ambient().with_identity(Some(alice().to_string())),
                &sdl,
            )
            .await
            .unwrap()
            .remove(0);

        // Register the branchable collection object itself with Alice as owner.
        acp.register_object(&alice(), &policy_id, "users", &version.collection_id)
            .await
            .unwrap();

        // Create two unregistered (public-doc) rows — on a branchable collection,
        // access falls back to the collection object's policy!
        let mutator = AutoCommitMutator::new(db.clone());
        for i in 0..3i64 {
            let mut doc = Document::new(version.clone());
            doc.set("name", NormalValue::String(format!("b-{i}")))
                .unwrap();
            doc.set("age", NormalValue::Int(i)).unwrap();
            mutator.create("BranchUser", doc).await.unwrap();
        }

        let volcano = QueryRunner::with_provider(
            AutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone());
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let sagax = QueryRunner::with_provider(
            AutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        let q = "query { BranchUser(order: {age: ASC}) { name age } }";
        // Alice owns collection -> sees all 3; Bob does not -> sees 0.
        assert_eq!(
            run_as(&sagax, q, Some(alice()), false).await,
            run_as(&volcano, q, Some(alice()), false).await
        );
        assert_eq!(
            run_as(&sagax, q, Some(bob()), false).await,
            serde_json::json!({ "BranchUser": [] })
        );
        assert_eq!(
            run_as(&sagax, q, Some(bob()), false).await,
            run_as(&volcano, q, Some(bob()), false).await
        );

        // Grant Bob reader on the collection -> now Bob sees all 3 on sagax too!
        acp.add_actor_relationship(
            &alice(),
            &bob(),
            &policy_id,
            "users",
            &version.collection_id,
            "reader",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            run_as(&sagax, q, Some(bob()), false).await,
            run_as(&volcano, q, Some(bob()), false).await
        );
        assert_eq!(rt.stats().answered, 4);
    })
    .unwrap();
}

#[test]
fn sagax_acp_explicit_txn_visibility_parity() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        let doc_id = create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "txn-secret",
            42,
            "gold",
        )
        .await;

        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let sagax = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry,
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        let q = "query { User { name age } }";
        let handle = sagax.begin_txn(true).await.unwrap();

        // Bob cannot read inside the snapshot taken before the grant.
        let mut req_before = QueryRequest::new(q);
        req_before.identity = Some(bob());
        let res_before = sagax.execute_in_txn(req_before, &handle).await;
        assert!(!res_before.has_errors(), "{:?}", res_before.errors);
        assert_eq!(res_before.data.unwrap(), serde_json::json!({ "User": [] }));

        // Grant Bob reader OUTSIDE the read-only transaction.
        acp.add_actor_relationship(
            &alice(),
            &bob(),
            &policy_id,
            "users",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();

        // Inside the SAME read-only transaction snapshot, Bob STILL sees [] (MVCC snapshot isolation!).
        let mut req_same_snap = QueryRequest::new(q);
        req_same_snap.identity = Some(bob());
        let res_same_snap = sagax.execute_in_txn(req_same_snap, &handle).await;
        assert!(!res_same_snap.has_errors(), "{:?}", res_same_snap.errors);
        assert_eq!(
            res_same_snap.data.unwrap(),
            serde_json::json!({ "User": [] }),
            "ACP reads in sagax must share the transaction's MVCC snapshot"
        );
        sagax.discard_txn(&handle).await.unwrap();

        // In a new autocommit read, Bob now sees the document.
        let res_after = run_as(&sagax, q, Some(bob()), false).await;
        assert_eq!(
            res_after,
            serde_json::json!({ "User": [{ "name": "txn-secret", "age": 42 }] })
        );
    })
    .unwrap();
}

#[test]
fn sagax_acp_eager_doc_id_show_deleted_and_strict_empty_parity() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;

        let volcano = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone());
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let sagax = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        // 1. Empty collection under `strict_access_reads = true` must succeed cleanly.
        let mut strict_req = QueryRequest::new("query { User { name } }");
        strict_req.identity = Some(bob());
        strict_req.context = RequestContext::ambient().with_strict_access_reads();
        let v_empty = volcano.execute(strict_req.clone()).await;
        let s_empty = sagax.execute(strict_req).await;
        assert!(!v_empty.has_errors() && !s_empty.has_errors());
        assert_eq!(s_empty.data, v_empty.data);

        // 2. Seed one Alice doc, one Bob doc, and one deleted Alice doc.
        let alice_id = create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "alice-live",
            21,
            "gold",
        )
        .await;
        let bob_id = create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&bob()),
            "bob-live",
            22,
            "gold",
        )
        .await;
        let deleted_id = create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "alice-del",
            23,
            "gold",
        )
        .await;
        AutoCommitMutator::new(db.clone())
            .delete("User", &document::DocID::from_string(&deleted_id).unwrap())
            .await
            .unwrap();

        // 3. DocIdMode::Eager (`filter: {_docID: {_in: [...]}}`) parity.
        let eager_q = format!(
            r#"query {{ User(filter: {{_docID: {{_in: ["{alice_id}", "{bob_id}"]}}}}, order: {{age: ASC}}) {{ _docID name }} }}"#
        );
        for id in [Some(alice()), Some(bob()), None] {
            assert_eq!(
                run_as(&sagax, &eager_q, id.clone(), false).await,
                run_as(&volcano, &eager_q, id, false).await
            );
        }

        // 4. `showDeleted: true` parity across Alice (owner) and Bob (stranger).
        let del_q = "query { User(showDeleted: true, order: {age: ASC}) { _docID _deleted name } }";
        for id in [Some(alice()), Some(bob()), None] {
            assert_eq!(
                run_as(&sagax, del_q, id.clone(), false).await,
                run_as(&volcano, del_q, id, false).await
            );
        }
    })
    .unwrap();
}

/// Before/after benchmark comparing Volcano vs `sagax` bitmask `AccessGate` on policied collections.
/// Run with:
/// `SAGAX_ACP_BENCH_DOCS=50000 cargo test --release -p db --test sagax_acp_parity sagax_acp_scale_benchmark -- --ignored --nocapture`
#[test]
#[ignore]
fn sagax_acp_scale_benchmark() {
    workers::block_on(async {
        let total_docs: i64 = std::env::var("SAGAX_ACP_BENCH_DOCS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(50_000);

        let (db, acp, policy_id, version) = setup_policied_db().await;
        let mutator = AutoCommitMutator::new(db.clone());
        let seed_start = Instant::now();
        for i in 0..total_docs {
            let mut doc = Document::new(version.clone());
            doc.set("name", NormalValue::String(format!("u-{i:06}")))
                .unwrap();
            doc.set("age", NormalValue::Int(i % 1000)).unwrap();
            doc.set(
                "tier",
                NormalValue::String(if i % 97 == 0 { "rare" } else { "common" }.to_owned()),
            )
            .unwrap();
            let created = mutator.create("User", doc).await.unwrap();
            let owner = if i % 2 == 0 { alice() } else { bob() };
            acp.register_doc_object(
                &owner,
                &policy_id,
                "users",
                &created.doc_id.to_string(),
                &[],
            )
            .await
            .unwrap();
        }
        eprintln!(
            "Seeded {total_docs} policied docs in {:.2}s",
            seed_start.elapsed().as_secs_f64()
        );

        let volcano = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone());

        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let sagax = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        let cases: [(&str, &str, Option<Did>, bool); 4] = [
            (
                "selective_filter_1pct (50% visible)",
                r#"query { User(filter: {tier: {_eq: "rare"}}) { name age } }"#,
                Some(alice()),
                false,
            ),
            (
                "full_scan_limit_20 (50% visible)",
                "query { User(limit: 20) { name age } }",
                Some(alice()),
                false,
            ),
            (
                "top_level_count (50% visible)",
                "query { COUNT(User: {}) }",
                Some(alice()),
                false,
            ),
            (
                "dac_bypass_count (100% visible)",
                "query { COUNT(User: {}) }",
                Some(alice()),
                true,
            ),
        ];

        eprintln!("\n| Scenario | Docs | Volcano (ms) | Sagax Bitmask (ms) | Speedup |");
        eprintln!("|----------|------|--------------|--------------------|---------|");
        for (label, q, id, bypass) in cases {
            // Warm up sagax compilation once.
            let warm = run_as(&sagax, q, id.clone(), bypass).await;
            rt.drain_all_jobs();
            let v_t0 = Instant::now();
            let expected = run_as(&volcano, q, id.clone(), bypass).await;
            let v_ms = v_t0.elapsed().as_secs_f64() * 1000.0;

            let s_t0 = Instant::now();
            let actual = run_as(&sagax, q, id.clone(), bypass).await;
            let s_ms = s_t0.elapsed().as_secs_f64() * 1000.0;

            assert_eq!(warm, expected);
            assert_eq!(actual, expected);
            eprintln!(
                "| {label} | {total_docs} | {v_ms:.2} | {s_ms:.2} | {:.2}x |",
                v_ms / s_ms.max(0.001)
            );
        }
    })
    .unwrap();
}

#[test]
fn remembered_query_preserves_ambient_dac_bypass_denied_and_strict_reads() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "secret-row",
            42,
            "gold",
        )
        .await;

        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        let gql = "query { User { name } }";
        // Warm remembered cache as Alice.
        let warm = run_as(&runner, gql, Some(alice()), false).await;
        assert_eq!(warm, serde_json::json!({ "User": [{ "name": "secret-row" }] }));
        assert_eq!(rt.remembered_len(), 1);

        // 1. Runner bound with `dac_bypass_denied` must refuse bypass even when
        //    `request.context` sets `with_dac_bypass(true)` on a remembered query!
        let restricted = runner.for_request(RequestContext::default().with_dac_bypass_denied());
        let mut req = QueryRequest::new(gql);
        req.identity = Some(dave());
        req.context = RequestContext::default().with_dac_bypass(true);
        let repeated_before = rt.stats().repeated;
        let resp = restricted.execute(req).await;
        assert!(!resp.has_errors(), "{:?}", resp.errors);
        assert_eq!(
            resp.data,
            Some(serde_json::json!({ "User": [] })),
            "ambient dac_bypass_denied must hold on remembered queries even when request requests bypass"
        );
        assert_eq!(
            rt.stats().repeated,
            repeated_before + 1,
            "remembered query path must have answered the restricted request"
        );

        // 2. Runner bound with `strict_access_reads` must fail closed on a remembered
        //    query when the ACP provider errors, even if `request.context` is non-strict.
        #[derive(Clone)]
        struct FailingReadAcp {
            open_sessions: Arc<std::sync::atomic::AtomicUsize>,
            strict_sessions: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl DocumentACP for FailingReadAcp {
            fn supports_transactions(&self) -> bool {
                true
            }
            fn bind_transaction(
                &self,
                _view: datastore::NamespaceView,
            ) -> Option<Arc<dyn DocumentACP>> {
                Some(Arc::new(self.clone()))
            }
            fn open_read_session(
                &self,
                scope: &acp::ReadAccessScope,
                _acpstore: Option<datastore::NamespaceView>,
            ) -> Option<Box<dyn acp::ReadAccessSession>> {
                self.open_sessions
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if scope.strict {
                    self.strict_sessions
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                None
            }
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[acp::DerivedRelationship],
            ) -> acp::Result<()> {
                Ok(())
            }
            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
                Ok(true)
            }
            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
                Ok(())
            }
            async fn check_doc_access(
                &self,
                _: &acp::Identity,
                _: acp::DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> acp::Result<bool> {
                Err(acp::Error::ProviderUnavailable("acp down".into()))
            }
            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
        }

        let failing_acp = Arc::new(FailingReadAcp {
            open_sessions: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            strict_sessions: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });

        let embedded_rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let embedded_warm_runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(embedded_rt.clone());
        let embedded_warm = run_as(&embedded_warm_runner, gql, Some(alice()), false).await;
        assert_eq!(
            embedded_warm,
            serde_json::json!({ "User": [{ "name": "secret-row" }] })
        );
        assert_eq!(embedded_rt.remembered_len(), 1);

        let runners = [
            (
                rt.clone(),
                QueryRunner::with_arc_registry_and_provider(
                    LensedAutoCommitFetcher::new(db.clone()),
                    DbCollectionProvider::new_arc(db.clone()),
                    Arc::new(DbTransactionRegistry::new(db.clone())),
                )
                .with_acp(failing_acp.clone())
                .with_sagax(rt.clone()),
            ),
            (
                embedded_rt.clone(),
                QueryRunner::with_provider(
                    LensedAutoCommitFetcher::new(db.clone()),
                    DbCollectionProvider::new_arc(db.clone()),
                )
                .with_acp(failing_acp.clone())
                .with_sagax(embedded_rt.clone()),
            ),
        ];

        for (runner_rt, base_failing_runner) in runners {
            let repeated_before = runner_rt.stats().repeated;
            let opens_before = failing_acp
                .open_sessions
                .load(std::sync::atomic::Ordering::SeqCst);
            let strict_before = failing_acp
                .strict_sessions
                .load(std::sync::atomic::Ordering::SeqCst);

            let mut non_strict_req = QueryRequest::new(gql);
            non_strict_req.identity = Some(dave());
            let non_strict_resp = base_failing_runner.execute(non_strict_req).await;
            assert!(!non_strict_resp.has_errors(), "{:?}", non_strict_resp.errors);
            assert_eq!(non_strict_resp.data, Some(serde_json::json!({ "User": [] })));
            assert_eq!(runner_rt.stats().repeated, repeated_before + 1);
            assert_eq!(
                failing_acp
                    .open_sessions
                    .load(std::sync::atomic::Ordering::SeqCst),
                opens_before + 1
            );
            assert_eq!(
                failing_acp
                    .strict_sessions
                    .load(std::sync::atomic::Ordering::SeqCst),
                strict_before
            );

            let strict_runner = base_failing_runner
                .for_request(RequestContext::default().with_strict_access_reads());
            let mut strict_req = QueryRequest::new(gql);
            strict_req.identity = Some(dave());
            strict_req.context = RequestContext::default();
            let strict_resp = strict_runner.execute(strict_req).await;
            assert!(
                strict_resp.has_errors(),
                "ambient strict_access_reads must fail the remembered query on ACP unavailability"
            );
            assert_eq!(
                failing_acp
                    .open_sessions
                    .load(std::sync::atomic::Ordering::SeqCst),
                opens_before + 2
            );
            assert_eq!(
                failing_acp
                    .strict_sessions
                    .load(std::sync::atomic::Ordering::SeqCst),
                strict_before + 1
            );
        }
    })
    .unwrap();
}

#[test]
fn strict_mode_limit_does_not_fault_on_rows_past_satisfied_limit() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        let mut doc_ids = Vec::new();
        for i in 0..4i64 {
            let id = create_doc(
                &db,
                &acp,
                &policy_id,
                &version,
                Some(&alice()),
                &format!("row-{i}"),
                10 + i,
                "gold",
            )
            .await;
            doc_ids.push(id);
        }
        // Doc 0 is allowed; every subsequent doc returns ProviderUnavailable!
        let allowed_doc = doc_ids[0].clone();

        struct FirstOkRestFailAcp {
            allowed: String,
        }

        #[async_trait::async_trait]
        impl DocumentACP for FirstOkRestFailAcp {
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[acp::DerivedRelationship],
            ) -> acp::Result<()> {
                Ok(())
            }
            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
                Ok(true)
            }
            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
                Ok(())
            }
            async fn check_doc_access(
                &self,
                _: &acp::Identity,
                _: acp::DocumentPermission,
                _: &str,
                _: &str,
                doc_id: &str,
            ) -> acp::Result<bool> {
                if doc_id == self.allowed {
                    Ok(true)
                } else {
                    Err(acp::Error::ProviderUnavailable("fault on later doc".into()))
                }
            }
            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
        }

        let fault_acp: Arc<dyn DocumentACP> = Arc::new(FirstOkRestFailAcp {
            allowed: allowed_doc,
        });
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let volcano = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(fault_acp.clone());
        let sagax = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(fault_acp)
        .with_sagax(rt.clone());

        let mut req_v = QueryRequest::new("query { User(limit: 1) { name } }");
        req_v.identity = Some(bob());
        req_v.context = RequestContext::default().with_strict_access_reads();
        let expected = volcano.execute(req_v).await;
        assert!(!expected.has_errors(), "{:?}", expected.errors);

        let mut req_s = QueryRequest::new("query { User(limit: 1) { name } }");
        req_s.identity = Some(bob());
        req_s.context = RequestContext::default().with_strict_access_reads();
        let actual = sagax.execute(req_s).await;
        assert!(
            !actual.has_errors(),
            "strict-mode LIMIT 1 must not fault on doc 2 when doc 1 satisfies LIMIT 1: {:?}",
            actual.errors
        );
        assert_eq!(actual.data, expected.data);
    })
    .unwrap();
}

#[test]
fn short_id_bitset_parity_across_multiple_64bit_words() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        let total = 150i64;
        let mut allowed_doc_ids = rapidhash::RapidHashSet::default();
        let mut allowed_short_ids = Vec::new();
        for i in 0..total {
            let tier = match i % 3 {
                0 => "gold",
                1 => "silver",
                _ => "bronze",
            };
            let id = create_doc(
                &db,
                &acp,
                &policy_id,
                &version,
                Some(&alice()),
                &format!("u-{i:03}"),
                i,
                tier,
            )
            .await;
            // Allow an irregular pattern spanning 3 64-bit mask words (0..63, 64..127, 128..149).
            if i % 3 == 0 || i == 63 || i == 64 || i == 127 || i == 128 || i == 149 {
                allowed_doc_ids.insert(id);
            }
        }

        // Discover the real storage `short_id`s for the allowed documents via a raw stream.
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let mut stream = query::fetcher::DocFetcher::open_raw_collection_stream(
            &fetcher,
            "User",
            &version.version_id,
            false,
            true,
            None,
        )
        .await
        .unwrap()
        .expect("raw stream");
        loop {
            let page = stream.next_page(256, 4 * 1024 * 1024).await.unwrap();
            if page.is_empty() {
                break;
            }
            for entry in page {
                if entry
                    .doc_id
                    .as_deref()
                    .is_some_and(|id| allowed_doc_ids.contains(id))
                {
                    allowed_short_ids.push(entry.short_id);
                }
            }
        }
        stream.close().await.unwrap();
        assert!(allowed_short_ids.len() > 50);

        struct BitsetAcp {
            allowed_docs: rapidhash::RapidHashSet<String>,
            mask: Arc<acp::DenseShortIdMask>,
        }

        struct BitsetSession {
            mask: Arc<acp::DenseShortIdMask>,
        }

        #[async_trait::async_trait]
        impl acp::ReadAccessSession for BitsetSession {
            async fn plan(&mut self) -> acp::ReadAccessResult<acp::AccessPlan> {
                Ok(acp::AccessPlan::ShortIdBitset(self.mask.clone()))
            }
            fn requires_doc_ids(&self) -> bool {
                false
            }
            async fn evaluate_mask(
                &mut self,
                candidates: &[acp::AccessCandidate<'_>],
                out_mask: &mut [u64],
            ) -> acp::ReadAccessResult<()> {
                let sids: Vec<u64> = candidates.iter().map(|c| c.short_id).collect();
                acp::ShortIdMask::mask_short_ids(self.mask.as_ref(), &sids, out_mask);
                Ok(())
            }
        }

        #[async_trait::async_trait]
        impl DocumentACP for BitsetAcp {
            fn open_read_session(
                &self,
                _scope: &acp::ReadAccessScope,
                _acpstore: Option<datastore::NamespaceView>,
            ) -> Option<Box<dyn acp::ReadAccessSession>> {
                Some(Box::new(BitsetSession {
                    mask: self.mask.clone(),
                }))
            }
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[acp::DerivedRelationship],
            ) -> acp::Result<()> {
                Ok(())
            }
            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
                Ok(true)
            }
            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
                Ok(())
            }
            async fn check_doc_access(
                &self,
                _: &acp::Identity,
                _: acp::DocumentPermission,
                _: &str,
                _: &str,
                doc_id: &str,
            ) -> acp::Result<bool> {
                Ok(self.allowed_docs.contains(doc_id))
            }
            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
        }

        let mask = Arc::new(
            acp::DenseShortIdMask::try_from_allowed_short_ids(&allowed_short_ids)
                .expect("dense mask"),
        );
        let bitset_acp: Arc<dyn DocumentACP> = Arc::new(BitsetAcp {
            allowed_docs: allowed_doc_ids,
            mask,
        });

        let volcano = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(bitset_acp.clone());
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let sagax = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(bitset_acp)
        .with_sagax(rt.clone());

        let queries = [
            "query { User(order: {age: ASC}) { _docID name age } }",
            "query { User(filter: {age: {_gte: 50}}, order: {age: DESC}, limit: 15, offset: 5) { name age } }",
            "query { User(groupBy: [tier], order: {tier: ASC}) { tier _c: COUNT(GROUP: {}) _s: SUM(GROUP: {field: age}) } }",
            "query { COUNT(User: {}) }",
            "query { SUM(User: {field: age}) }",
        ];
        for q in queries {
            let before = rt.stats().answered;
            let expected = run_as(&volcano, q, Some(bob()), false).await;
            let actual = run_as(&sagax, q, Some(bob()), false).await;
            assert_eq!(actual, expected, "ShortIdBitset parity mismatch for {q}");
            assert_eq!(
                rt.stats().answered,
                before + 1,
                "ShortIdBitset query must execute on sagax: {q}"
            );
        }
    })
    .unwrap();
}

#[test]
fn writable_explicit_txn_validates_acp_reads_against_concurrent_revoke() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        let doc_id = create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "shared-row",
            30,
            "gold",
        )
        .await;
        acp.add_actor_relationship(
            &alice(),
            &bob(),
            &policy_id,
            "users",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();

        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry,
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_acp(acp.clone())
        .with_sagax(rt.clone());

        // Start a writable explicit transaction as Bob and read via sagax.
        let handle = runner.begin_txn(false).await.unwrap();
        let mut read_req = QueryRequest::new("query { User { name age } }");
        read_req.identity = Some(bob());
        let read_resp = runner.execute_in_txn(read_req, &handle).await;
        assert!(!read_resp.has_errors(), "{:?}", read_resp.errors);
        assert_eq!(
            read_resp.data,
            Some(serde_json::json!({ "User": [{ "name": "shared-row", "age": 30 }] }))
        );
        assert_eq!(
            rt.stats().answered,
            1,
            "writable txn read must execute on sagax with validated ACP reads"
        );

        // Concurrently revoke Bob's reader tuple outside the transaction.
        acp.delete_actor_relationship(
            &alice(),
            &bob(),
            &policy_id,
            "users",
            &doc_id,
            "reader",
            &[],
        )
        .await
        .unwrap();

        // Perform a write in Bob's transaction so SSI commit validation runs against
        // the validated ACP read set recorded during the sagax query.
        let mut write_req = QueryRequest::new(
            r#"mutation { create_User(input: {name: "bobs-write", age: 99, tier: "silver"}) { _docID } }"#,
        );
        write_req.identity = Some(bob());
        let write_resp = runner.execute_in_txn(write_req, &handle).await;
        assert!(!write_resp.has_errors(), "{:?}", write_resp.errors);

        let commit_res = runner.commit_txn(&handle).await;
        assert!(
            commit_res.is_err(),
            "writable txn must conflict at commit when a sagax-read ACP tuple was concurrently revoked"
        );
    })
    .unwrap();
}

#[test]
fn non_transactional_provider_denies_stranger_and_fails_closed_on_registry_runner() {
    workers::block_on(async {
        let (db, acp, policy_id, version) = setup_policied_db().await;
        create_doc(
            &db,
            &acp,
            &policy_id,
            &version,
            Some(&alice()),
            "secret-row",
            42,
            "gold",
        )
        .await;

        struct NonTransactionalAcp {
            allowed_actor: Option<Did>,
            fail_unavailable: bool,
        }

        #[async_trait::async_trait]
        impl DocumentACP for NonTransactionalAcp {
            fn supports_transactions(&self) -> bool {
                false
            }
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[acp::DerivedRelationship],
            ) -> acp::Result<()> {
                Ok(())
            }
            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
                Ok(true)
            }
            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
                Ok(())
            }
            async fn check_doc_access(
                &self,
                identity: &acp::Identity,
                _: acp::DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> acp::Result<bool> {
                if self.fail_unavailable {
                    return Err(acp::Error::ProviderUnavailable("external acp down".into()));
                }
                Ok(self
                    .allowed_actor
                    .as_ref()
                    .is_some_and(|did| identity.did() == Some(did)))
            }
            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> acp::Result<bool> {
                Ok(false)
            }
        }

        let gql = "query { User { name } }";

        // 1. Non-transactional provider (like Vera) on a registry runner:
        //    owner sees the row, stranger gets an empty answer from the compiled path.
        let non_tx_acp: Arc<dyn DocumentACP> = Arc::new(NonTransactionalAcp {
            allowed_actor: Some(alice()),
            fail_unavailable: false,
        });
        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_acp(non_tx_acp)
        .with_sagax(rt.clone());

        let alice_data = run_as(&runner, gql, Some(alice()), false).await;
        assert_eq!(
            alice_data,
            serde_json::json!({ "User": [{ "name": "secret-row" }] })
        );
        assert_eq!(
            rt.stats().answered,
            1,
            "owner query through OverlayReadSession must execute on sagax"
        );

        let answered_before = rt.stats().answered;
        let stranger_data = run_as(&runner, gql, Some(dave()), false).await;
        assert_eq!(
            stranger_data,
            serde_json::json!({ "User": [] }),
            "stranger must be denied via OverlayReadSession on registry runner"
        );
        assert_eq!(
            rt.stats().answered,
            answered_before + 1,
            "stranger denial must be answered on the compiled path"
        );

        // 2. Non-transactional failing provider on a registry runner:
        //    non-strict hides the row on the compiled path; strict surfaces the error.
        let failing_acp: Arc<dyn DocumentACP> = Arc::new(NonTransactionalAcp {
            allowed_actor: None,
            fail_unavailable: true,
        });
        let fail_rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                enable_graphql_cache: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let fail_runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_acp(failing_acp)
        .with_sagax(fail_rt.clone());

        let non_strict_data = run_as(&fail_runner, gql, Some(dave()), false).await;
        assert_eq!(
            non_strict_data,
            serde_json::json!({ "User": [] }),
            "non-strict query with failing non-transactional provider must return empty"
        );
        assert_eq!(
            fail_rt.stats().answered,
            1,
            "non-strict failing non-transactional query must run on the compiled path"
        );

        let mut strict_req = QueryRequest::new(gql);
        strict_req.identity = Some(dave());
        strict_req.context = RequestContext::default().with_strict_access_reads();
        let strict_resp = fail_runner.execute(strict_req).await;
        assert!(
            strict_resp.has_errors(),
            "strict query with failing non-transactional provider must surface an error"
        );
    })
    .unwrap();
}
