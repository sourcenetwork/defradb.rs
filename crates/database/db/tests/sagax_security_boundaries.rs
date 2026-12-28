//! Security & boundary regressions for the `sagax` query bridge:
//! 1. Pinned-version & TOCTOU ACP / policy / schema bypass checks on raw streams.
//! 2. Raw stream hardening across `LensedAutoCommitFetcher`, `AutoCommitFetcher`,
//!    `LensedDocFetcher`, and `DbDocFetcher` (version match, `policy`, `policy_cid`,
//!    view, chunk, embedded-only).
//! 3. Explicit / writable transactions with uncommitted schemas or indexes never
//!    pollute global `SagaxRuntime` (`Bindings`, `catalog_version`, `layout_digest`,
//!    `remembered` cache, or P2P plan sharing).
//! 4. Remembered-query execution and timeout errors propagate immediately rather
//!    than falling back to re-execute the query from scratch.
//! 5. P2P compiled-query catalog registration excludes unresolved `policy_cid`,
//!    view, chunk, and embedded-only collections, and refuses ungated peer plans
//!    for inline-policied collections.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use acp::{PersistentZanzibarStore, ZanzibarDocumentACP};
use async_trait::async_trait;
use db::compiled_queries::{CompiledQueries, CompiledQueryOptions};
use db::{
    AutoCommitFetcher, AutoCommitMutator, DacPolicies, DbCollectionProvider, DbDocFetcher,
    DbTransactionRegistry, LensedAutoCommitFetcher, LensedDocFetcher, DB,
};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use identity::Did;
use query::doc_stream::DocStream;
use query::error::{QueryError, Result as QueryResult, TransactionError};
use query::fetcher::{DocFetcher, FetchByIdsResult, RawDocEntry, RawDocStream};
use query::mutator::DocMutator;
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use query::sagax_bridge::sharing::encode_shared_plan;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use sagax::CompilePolicy;
use schema::{ChunkSource, IndexedFieldDescription, QuerySource};
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
use storage::RegolithStore;

const POLICY_YAML: &str = r#"
name: Secret Rows
resources:
  - name: secrets
    relations:
      - name: reader
        types:
          - actor
    permissions:
      - name: read
        expr: reader
      - name: update
        expr: reader
      - name: delete
        expr: reader
"#;

fn owner_did() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn stranger_did() -> Did {
    Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap()
}

async fn open_db_with_acp() -> (Arc<DB>, Arc<ZanzibarDocumentACP>, String) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
    let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store));
    db.set_dac_policies(Arc::new(DacPolicies::local(zanzibar.clone())));
    let acp = Arc::new(ZanzibarDocumentACP::new(zanzibar));
    db.set_document_acp(acp.clone());
    let policy_id = db
        .add_dac_policy_as(
            &RequestContext::ambient().with_identity(Some(owner_did().to_string())),
            POLICY_YAML,
        )
        .await
        .unwrap();
    (db, acp, policy_id)
}

#[test]
fn pinned_version_and_toctou_cannot_bypass_acp_via_sagax() {
    workers::block_on(async {
        let (db, acp, policy_id) = open_db_with_acp().await;
        let v1 = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Secret @governed(root: "secret-root") @index(name: "tag_idx", includes: [{field: "tag"}]) { tag: String note: String }"#,
            )
            .await
            .unwrap()
            .remove(0);
        assert!(v1.policy.is_none());

        // Patch collection to v2 with an ACP policy attached.
        let patch = serde_json::json!([{
            "op": "add",
            "path": "/Secret/Policy",
            "value": { "ID": policy_id, "ResourceName": "secrets" }
        }])
        .to_string();
        db.patch_collection(
            &RequestContext::ambient().with_identity(Some(owner_did().to_string())),
            &patch,
            None,
        )
        .await
        .unwrap();
        let v2 = db.get_collection("Secret").unwrap().unwrap();
        assert_ne!(v1.version_id, v2.version_id());
        assert!(v2.schema().policy.is_some());

        // Create a private document owned by `owner_did`.
        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let writer = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry.clone(),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_acp(acp.clone());
        let mut create_req = QueryRequest::new(
            r#"mutation { create_Secret(input: {tag: "top", note: "classified"}) { _docID } }"#,
        );
        create_req.identity = Some(owner_did());
        let created = writer.execute(create_req).await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let index_params = IndexScanParams {
            index_name: "tag_idx".to_owned(),
            scan_type: IndexScanType::ExactMatch {
                values: vec![NormalValue::String("top".to_owned())],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };

        // 1. Direct fetcher boundary checks: stale policy-less v1 must be declined
        // (`Ok(None)`) across all four raw-stream fetchers, while active policy-protected
        // v2 opens a stream whose reads are gated by `AccessGate`.
        let lensed_auto = LensedAutoCommitFetcher::new(db.clone());
        let plain_auto = AutoCommitFetcher::new(db.clone());
        assert!(
            lensed_auto
                .open_raw_collection_stream("Secret", v1.version_id.as_str(), false, false, None)
                .await
                .unwrap()
                .is_none(),
            "LensedAutoCommitFetcher must decline stale collection stream for v1"
        );
        assert!(
            lensed_auto
                .open_raw_index_stream(
                    "Secret",
                    v1.version_id.as_str(),
                    &index_params,
                    false,
                    false,
                    None
                )
                .await
                .unwrap()
                .is_none(),
            "LensedAutoCommitFetcher must decline stale index stream for v1"
        );
        assert!(
            plain_auto
                .open_raw_collection_stream("Secret", v1.version_id.as_str(), false, false, None)
                .await
                .unwrap()
                .is_none(),
            "AutoCommitFetcher must decline stale collection stream for v1"
        );
        assert!(
            plain_auto
                .open_raw_index_stream(
                    "Secret",
                    v1.version_id.as_str(),
                    &index_params,
                    false,
                    false,
                    None
                )
                .await
                .unwrap()
                .is_none(),
            "AutoCommitFetcher must decline stale index stream for v1"
        );

        let ro_txn = db.new_txn(true).await.unwrap();
        let lensed_txn = LensedDocFetcher::new(db.clone(), ro_txn, db.lens_store().clone());
        assert!(
            lensed_txn
                .open_raw_collection_stream("Secret", v1.version_id.as_str(), false, false, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            lensed_txn
                .open_raw_index_stream(
                    "Secret",
                    v1.version_id.as_str(),
                    &index_params,
                    false,
                    false,
                    None
                )
                .await
                .unwrap()
                .is_none()
        );
        drop(lensed_txn);

        let ro_txn = db.new_txn(true).await.unwrap();
        let plain_txn = DbDocFetcher::new(ro_txn);
        assert!(
            plain_txn
                .open_raw_collection_stream("Secret", v1.version_id.as_str(), false, false, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            plain_txn
                .open_raw_index_stream(
                    "Secret",
                    v1.version_id.as_str(),
                    &index_params,
                    false,
                    false,
                    None
                )
                .await
                .unwrap()
                .is_none()
        );
        drop(plain_txn);

        // 1b. Active policied v2 answered via sagax hides secret from stranger, reveals to owner.
        let rt_active = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let active_runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt_active.clone());
        let mut stranger_req =
            QueryRequest::new(r#"query { Secret(filter: {tag: {_eq: "top"}}) { tag note } }"#);
        stranger_req.identity = Some(stranger_did());
        let stranger_resp = active_runner.execute(stranger_req).await;
        assert!(!stranger_resp.has_errors(), "{:?}", stranger_resp.errors);
        assert_eq!(stranger_resp.data, Some(serde_json::json!({ "Secret": [] })));
        let mut owner_req =
            QueryRequest::new(r#"query { Secret(filter: {tag: {_eq: "top"}}) { tag note } }"#);
        owner_req.identity = Some(owner_did());
        let owner_resp = active_runner.execute(owner_req).await;
        assert!(!owner_resp.has_errors(), "{:?}", owner_resp.errors);
        assert_eq!(
            owner_resp.data,
            Some(serde_json::json!({ "Secret": [{ "tag": "top", "note": "classified" }] }))
        );
        assert_eq!(rt_active.stats().answered, 2);

        // 2. Embedded runner with pinned v1 (no policy) must NOT answer via sagax.
        let rt_pinned = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let embedded = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_acp(acp.clone())
        .with_sagax(rt_pinned.clone());

        let mut pinned_req = QueryRequest::new("query { Secret { tag note } }");
        pinned_req.identity = Some(stranger_did());
        pinned_req.context =
            RequestContext::ambient().with_collection_version(Some(v1.version_id.clone()));
        let _ = embedded.execute(pinned_req).await;
        assert_eq!(
            rt_pinned.stats().answered,
            0,
            "pinned version must never execute on sagax fast path"
        );

        // 3. Simulated TOCTOU: runner holds stale v1 (policy=None) in its provider while
        // DB has already moved active Secret to v2 (with policy). sagax must decline!
        let rt_toctou = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let stale_runner =
            QueryRunner::new(LensedAutoCommitFetcher::new(db.clone()), vec![v1.clone()])
                .with_acp(acp)
                .with_sagax(rt_toctou.clone());
        let mut stale_req =
            QueryRequest::new(r#"query { Secret(filter: {tag: {_eq: "top"}}) { tag note } }"#);
        stale_req.identity = Some(stranger_did());
        let _ = stale_runner.execute(stale_req).await;
        assert_eq!(
            rt_toctou.stats().answered,
            0,
            "stale TOCTOU collection schema must be declined by raw stream version/policy check"
        );
    })
    .unwrap();
}

#[test]
fn a_stale_version_never_answers_on_sagax_and_a_current_one_does() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        // Eligible throughout: no policy, no view, no chunk, not embedded-only.
        // Only the version differs, so the version check is the only thing that
        // can decline the old one.
        let old = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Item @index(name: "age_idx", includes: [{field: "age"}]) { name: String age: Int }"#,
            )
            .await
            .unwrap()
            .remove(0);
        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Item/Fields/-","value":{"Name":"city","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let current = db.get_collection("Item").unwrap().unwrap();
        assert_ne!(old.version_id, current.version_id());
        assert!(query::sagax_bridge::is_sagax_eligible_collection(
            current.schema()
        ));

        let mut doc = Document::new(current.schema().clone());
        doc.set("name", NormalValue::String("row".to_owned()))
            .unwrap();
        doc.set("age", NormalValue::Int(7)).unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Item", doc)
            .await
            .unwrap();

        let index_params = IndexScanParams {
            index_name: "age_idx".to_owned(),
            scan_type: IndexScanType::ExactMatch {
                values: vec![NormalValue::Int(7)],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };

        let lensed_auto = LensedAutoCommitFetcher::new(db.clone());
        let plain_auto = AutoCommitFetcher::new(db.clone());
        for stream in [
            lensed_auto
                .open_raw_collection_stream("Item", &old.version_id, false, false, None)
                .await
                .unwrap(),
            plain_auto
                .open_raw_collection_stream("Item", &old.version_id, false, false, None)
                .await
                .unwrap(),
        ] {
            assert!(
                stream.is_none(),
                "an eligible collection's stale version must still be declined"
            );
        }
        for stream in [
            lensed_auto
                .open_raw_index_stream("Item", &old.version_id, &index_params, false, false, None)
                .await
                .unwrap(),
            plain_auto
                .open_raw_index_stream("Item", &old.version_id, &index_params, false, false, None)
                .await
                .unwrap(),
        ] {
            assert!(
                stream.is_none(),
                "an eligible collection's stale version must be declined on the index path too"
            );
        }
        // The same eligible collection at its current version opens, so the
        // assertions above are the version check and nothing else.
        for opened in [
            lensed_auto
                .open_raw_collection_stream("Item", current.version_id(), false, false, None)
                .await
                .unwrap(),
            plain_auto
                .open_raw_collection_stream("Item", current.version_id(), false, false, None)
                .await
                .unwrap(),
            lensed_auto
                .open_raw_index_stream(
                    "Item",
                    current.version_id(),
                    &index_params,
                    false,
                    false,
                    None,
                )
                .await
                .unwrap(),
            plain_auto
                .open_raw_index_stream(
                    "Item",
                    current.version_id(),
                    &index_params,
                    false,
                    false,
                    None,
                )
                .await
                .unwrap(),
        ] {
            assert!(
                opened.is_some(),
                "the current version of an eligible collection must open a raw stream"
            );
        }

        let ro_txn = db.new_txn(true).await.unwrap();
        let lensed_txn = LensedDocFetcher::new(db.clone(), ro_txn, db.lens_store().clone());
        let ro_txn = db.new_txn(true).await.unwrap();
        let plain_txn = DbDocFetcher::new(ro_txn);
        for stream in [
            lensed_txn
                .open_raw_collection_stream("Item", &old.version_id, false, false, None)
                .await
                .unwrap(),
            plain_txn
                .open_raw_collection_stream("Item", &old.version_id, false, false, None)
                .await
                .unwrap(),
        ] {
            assert!(
                stream.is_none(),
                "a transaction fetcher must decline the stale version of an eligible collection"
            );
        }
        for opened in [
            lensed_txn
                .open_raw_collection_stream("Item", current.version_id(), false, false, None)
                .await
                .unwrap(),
            plain_txn
                .open_raw_collection_stream("Item", current.version_id(), false, false, None)
                .await
                .unwrap(),
        ] {
            assert!(
                opened.is_some(),
                "a transaction fetcher must open the current version of an eligible collection"
            );
        }
    })
    .unwrap();
}

#[test]
fn pinned_version_on_the_registry_runner_never_answers_on_sagax() {
    workers::block_on(async {
        let (db, acp, policy_id) = open_db_with_acp().await;
        let v1 = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Secret @governed(root: "secret-root") { tag: String note: String }"#,
            )
            .await
            .unwrap()
            .remove(0);
        assert!(v1.policy.is_none());
        let patch = serde_json::json!([{
            "op": "add",
            "path": "/Secret/Policy",
            "value": { "ID": policy_id, "ResourceName": "secrets" }
        }])
        .to_string();
        db.patch_collection(
            &RequestContext::ambient().with_identity(Some(owner_did().to_string())),
            &patch,
            None,
        )
        .await
        .unwrap();
        let v2 = db.get_collection("Secret").unwrap().unwrap();
        assert!(v2.schema().policy.is_some());

        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry,
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_acp(acp.clone());
        let mut create_req = QueryRequest::new(
            r#"mutation { create_Secret(input: {tag: "top", note: "classified"}) { _docID } }"#,
        );
        create_req.identity = Some(owner_did());
        let created = runner.execute(create_req).await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        // A registry-backed runner pins the requested version into its turn's
        // transaction, so the raw stream would load exactly that version and its
        // own version check would pass. Only the select's pinned-version gate
        // keeps this request off the fused path.
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_sagax(rt.clone())
        .with_acp(acp);
        let mut pinned =
            QueryRequest::new(r#"query { Secret(filter: {tag: {_eq: "top"}}) { tag note } }"#);
        pinned.identity = Some(stranger_did());
        pinned.context =
            RequestContext::ambient().with_collection_version(Some(v1.version_id.clone()));
        let response = runner.execute(pinned).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            rt.stats().answered,
            0,
            "a request pinned to the policy-less version must never answer on sagax"
        );
    })
    .unwrap();
}

#[test]
fn a_read_only_explicit_transaction_never_fills_the_remembered_cache() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(
                &RequestContext::ambient(),
                "type Item { name: String age: Int }",
            )
            .await
            .unwrap()
            .remove(0);
        let mut doc = Document::new(version);
        doc.set("name", NormalValue::String("one".to_owned()))
            .unwrap();
        doc.set("age", NormalValue::Int(2)).unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Item", doc)
            .await
            .unwrap();

        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
        )
        .with_sagax(rt.clone());

        let query = "query { Item(filter: {age: {_gt: 1}}) { name age } }";
        let handle = runner.begin_txn(true).await.unwrap();
        let read = runner
            .execute_in_txn(QueryRequest::new(query), &handle)
            .await;
        assert!(!read.has_errors(), "{:?}", read.errors);
        assert_eq!(read.data.unwrap()["Item"][0]["name"], "one");
        runner.discard_txn(&handle).await.unwrap();
        rt.drain_all_jobs();
        assert_eq!(
            rt.remembered_len(),
            0,
            "a read-only explicit transaction must not populate the global remembered cache"
        );

        // The control: the same query in autocommit is remembered.
        let autocommit = runner.execute(QueryRequest::new(query)).await;
        assert!(!autocommit.has_errors(), "{:?}", autocommit.errors);
        rt.drain_all_jobs();
        assert_eq!(
            rt.remembered_len(),
            1,
            "the same query in autocommit must be remembered"
        );
    })
    .unwrap();
}

#[test]
fn a_concurrently_dropped_index_declines_the_remembered_plan_and_replans() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Item @index(name: "age_idx", includes: [{field: "age"}]) { name: String age: Int }"#,
        )
        .await
        .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        for age in 0..4i64 {
            let mut doc = Document::new(
                db.get_collection("Item")
                    .unwrap()
                    .unwrap()
                    .schema()
                    .clone(),
            );
            doc.set("name", NormalValue::String(format!("row-{age}")))
                .unwrap();
            doc.set("age", NormalValue::Int(age)).unwrap();
            mutator.create("Item", doc).await.unwrap();
        }

        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_sagax(rt.clone());

        let query = r#"query { Item(filter: {age: {_eq: 2}}) { name age } }"#;
        let expected = serde_json::json!({ "Item": [{ "name": "row-2", "age": 2 }] });
        let first = runner.execute(QueryRequest::new(query)).await;
        assert!(!first.has_errors(), "{:?}", first.errors);
        assert_eq!(first.data.clone(), Some(expected.clone()));
        rt.drain_all_jobs();
        let (remembered, answered) = (rt.remembered_len(), rt.stats().answered);
        assert_eq!(remembered, 1, "the indexed query is remembered");

        // Dropping an index keeps the collection version, so the remembered plan
        // still matches the collection and is tried; only the index is gone.
        db.drop_index("Item", "age_idx").await.unwrap();
        let after_drop = db.get_collection("Item").unwrap().unwrap();
        assert!(
            after_drop.schema().indexes.is_empty(),
            "the dropped index is gone from the definition"
        );
        // The plan the node lowers names the dropped index while the version
        // still matches it. Raw admission declines it, which is what lets the
        // read replan instead of failing on `index not found`.
        let params = IndexScanParams {
            index_name: "age_idx".to_owned(),
            scan_type: IndexScanType::ExactMatch {
                values: vec![NormalValue::Int(2)],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        assert!(
            LensedAutoCommitFetcher::new(db.clone())
                .open_raw_index_stream(
                    "Item",
                    after_drop.version_id(),
                    &params,
                    false,
                    false,
                    None,
                )
                .await
                .expect("a dropped index is a decline, never an error")
                .is_none(),
            "a raw index stream for a dropped index must decline the stale plan"
        );

        let after = runner.execute(QueryRequest::new(query)).await;
        assert!(
            !after.has_errors(),
            "a remembered plan whose index was dropped must replan, not fail the read: {:?}",
            after.errors
        );
        assert_eq!(after.data, Some(expected));
        assert!(
            rt.stats().answered >= answered,
            "the read is answered, whether by the fused path or the ordinary one"
        );
    })
    .unwrap();
}

#[test]
fn raw_streams_decline_policy_cid_view_chunk_and_embedded_only() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let base = db
            .add_collection(&RequestContext::ambient(), "type Base { name: String }")
            .await
            .unwrap()
            .remove(0);

        let mut with_policy_cid = base.clone();
        with_policy_cid.name = "BoundPolicy".to_owned();
        with_policy_cid.version_id = "v-policy-cid".to_owned();
        with_policy_cid.policy_cid = Some("bafy-policy-cid".to_owned());

        let mut view = base.clone();
        view.name = "ViewCol".to_owned();
        view.version_id = "v-view".to_owned();
        view.query = Some(QuerySource::new(serde_json::json!({})));

        let mut chunk = base.clone();
        chunk.name = "ChunkCol".to_owned();
        chunk.version_id = "v-chunk".to_owned();
        chunk.chunk_of = Some(ChunkSource {
            collection: "Parent".to_owned(),
            field_name: "body".to_owned(),
        });

        let mut embedded_only = base.clone();
        embedded_only.name = "EmbeddedCol".to_owned();
        embedded_only.version_id = "v-embedded".to_owned();
        embedded_only.is_embedded_only = true;

        let txn = db.new_txn(false).await.unwrap();
        let sys = txn.systemstore().unwrap();
        for col in [&with_policy_cid, &view, &chunk, &embedded_only] {
            sys.set(
                &CollectionNameKey::new(&col.name).bytes(),
                col.version_id.as_bytes(),
            )
            .await
            .unwrap();
            sys.set(
                &CollectionKey::new(&col.version_id).bytes(),
                &serde_json::to_vec(col).unwrap(),
            )
            .await
            .unwrap();
        }
        drop(sys);
        txn.commit().await.unwrap();

        let lensed = LensedAutoCommitFetcher::new(db.clone());
        let plain = AutoCommitFetcher::new(db.clone());
        for col in [&with_policy_cid, &view, &chunk, &embedded_only] {
            assert!(
                lensed
                    .open_raw_collection_stream(&col.name, &col.version_id, false, false, None)
                    .await
                    .unwrap()
                    .is_none(),
                "LensedAutoCommitFetcher must decline {}",
                col.name
            );
            assert!(
                plain
                    .open_raw_collection_stream(&col.name, &col.version_id, false, false, None)
                    .await
                    .unwrap()
                    .is_none(),
                "AutoCommitFetcher must decline {}",
                col.name
            );
        }
    })
    .unwrap();
}

#[test]
fn uncommitted_txn_schema_and_index_changes_never_pollute_global_sagax_runtime() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let committed = db
            .add_collection(
                &RequestContext::ambient(),
                r#"type Item @index(name: "committed_age_idx", includes: [{field: "age"}]) { name: String age: Int }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let mutator = AutoCommitMutator::new(db.clone());
        for i in 0..5i64 {
            let mut doc = Document::new(committed.clone());
            doc.set("name", NormalValue::String(format!("item-{i}")))
                .unwrap();
            doc.set("age", NormalValue::Int(i)).unwrap();
            mutator.create("Item", doc).await.unwrap();
        }

        let rt = Arc::new(
            SagaxRuntime::new(SagaxConfig {
                compile_policy: CompilePolicy::FirstRun,
                force_jit_multi_filter: true,
                ..SagaxConfig::default()
            })
            .unwrap(),
        );
        let shared_events = Arc::new(AtomicUsize::new(0));
        let shared_counter = shared_events.clone();
        rt.set_share_sink(Arc::new(move |_| {
            shared_counter.fetch_add(1, Ordering::Relaxed);
            true
        }));

        let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            registry,
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_sagax(rt.clone());

        let committed_query = "query { Item(filter: {age: {_gt: 1}}) { name age } }";
        let first = runner.execute(QueryRequest::new(committed_query)).await;
        assert!(!first.has_errors(), "{:?}", first.errors);
        rt.drain_all_jobs();
        assert_eq!(rt.remembered_len(), 1);
        assert!(rt.has_binding(&committed.version_id));

        let snap_before = rt.catalog_snapshot();
        let remembered_before = rt.remembered_len();
        let shared_before = shared_events.load(Ordering::Relaxed);
        let answered_before = rt.stats().answered;

        // 1. Explicit writable txn adds an uncommitted collection, queries it, then discards.
        let handle = runner.begin_txn(false).await.unwrap();
        let txn_ctx = RequestContext::ambient().with_txn(Some(handle.as_str().parse().unwrap()));
        let temp_col = runner
            .add_collection_as(
                &txn_ctx,
                "type TempOnly { title: String score: Int }",
                schema::IfExists::Refuse,
            )
            .await
            .unwrap()
            .remove(0);
        let add_doc = runner
            .execute_in_txn(
                QueryRequest::new(
                    r#"mutation { create_TempOnly(input: {title: "a", score: 10}) { title } }"#,
                ),
                &handle,
            )
            .await;
        assert!(!add_doc.has_errors(), "{:?}", add_doc.errors);
        let read_temp = runner
            .execute_in_txn(
                QueryRequest::new(
                    "query { TempOnly(filter: {_and: [{score: {_gt: 0}}, {score: {_lt: 20}}]}) { title score } }",
                ),
                &handle,
            )
            .await;
        assert!(!read_temp.has_errors(), "{:?}", read_temp.errors);
        assert_eq!(read_temp.data.unwrap()["TempOnly"][0]["title"], "a");
        runner.discard_txn(&handle).await.unwrap();
        rt.drain_all_jobs();

        assert_eq!(
            rt.catalog_snapshot(),
            snap_before,
            "uncommitted add_collection must not change catalog_version, layout_digest, or bindings"
        );
        assert!(
            !rt.has_binding(&temp_col.version_id),
            "uncommitted collection version must never enter global Bindings"
        );
        assert_eq!(rt.remembered_len(), remembered_before);
        assert_eq!(rt.stats().answered, answered_before);
        assert_eq!(shared_events.load(Ordering::Relaxed), shared_before);

        // 2. Explicit writable txn patches committed Item, queries it, then discards.
        let handle = runner.begin_txn(false).await.unwrap();
        let txn_ctx = RequestContext::ambient().with_txn(Some(handle.as_str().parse().unwrap()));
        let patch = r#"[{"op":"add","path":"/Item/Fields/-","value":{"Name":"tag","Kind":"String"}}]"#;
        runner
            .patch_collection_as(&txn_ctx, patch, None)
            .await
            .unwrap();
        let patched_query = "query { Item(filter: {age: {_gt: 1}}) { name tag } }";
        let read_patched = runner
            .execute_in_txn(QueryRequest::new(patched_query), &handle)
            .await;
        assert!(!read_patched.has_errors(), "{:?}", read_patched.errors);
        runner.discard_txn(&handle).await.unwrap();
        rt.drain_all_jobs();

        assert_eq!(
            rt.catalog_snapshot(),
            snap_before,
            "uncommitted patch_collection must not mutate global catalog_version or bindings"
        );
        assert_eq!(rt.remembered_len(), remembered_before);
        assert_eq!(rt.stats().answered, answered_before);
        assert_eq!(shared_events.load(Ordering::Relaxed), shared_before);

        // 3. Explicit writable txn creates an uncommitted index and drops a committed index
        // on Item, queries it, then discards: global catalog, bindings, remembered cache,
        // and P2P sharing must remain untouched.
        let handle = runner.begin_txn(false).await.unwrap();
        let txn_ctx = RequestContext::ambient().with_txn(Some(handle.as_str().parse().unwrap()));
        runner
            .create_index_in_txn_as(
                &txn_ctx,
                "Item",
                Some("uncommitted_name_idx"),
                vec![IndexedFieldDescription {
                    name: "name".to_owned(),
                    descending: false,
                }],
                schema::IndexKind::default(),
            )
            .await
            .unwrap();
        runner
            .drop_index_in_txn_as(&txn_ctx, "Item", "committed_age_idx")
            .await
            .unwrap();
        let read_indexed = runner
            .execute_in_txn(QueryRequest::new(committed_query), &handle)
            .await;
        assert!(!read_indexed.has_errors(), "{:?}", read_indexed.errors);
        runner.discard_txn(&handle).await.unwrap();
        rt.drain_all_jobs();

        assert_eq!(rt.catalog_snapshot(), snap_before);
        assert_eq!(rt.remembered_len(), remembered_before);
        assert_eq!(rt.stats().answered, answered_before);
        assert_eq!(shared_events.load(Ordering::Relaxed), shared_before);

        // Committed remembered query must still be intact and hit on repeat.
        let repeat = runner.execute(QueryRequest::new(committed_query)).await;
        assert!(!repeat.has_errors(), "{:?}", repeat.errors);
        assert_eq!(repeat.data, first.data);
        assert_eq!(
            rt.stats().repeated,
            1,
            "committed remembered entry must remain intact after uncommitted txn discards"
        );
    })
    .unwrap();
}

/// Fault-injecting raw stream to verify `run_remembered` propagates execution
/// and timeout errors instead of falling back to Volcano.
struct FaultyRawStream {
    mode: FaultMode,
}

#[derive(Clone, Copy)]
enum FaultMode {
    Error,
    Hang,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl RawDocStream for FaultyRawStream {
    async fn next_page(
        &mut self,
        _max_docs: usize,
        _max_bytes: usize,
    ) -> QueryResult<Vec<RawDocEntry>> {
        match self.mode {
            FaultMode::Error => Err(QueryError::execution("injected raw stream failure")),
            FaultMode::Hang => futures::future::pending().await,
        }
    }

    async fn resolve_doc_ids(&mut self, short_ids: &[u64]) -> QueryResult<Vec<Option<String>>> {
        Ok(vec![None; short_ids.len()])
    }

    fn open_access_session(
        &self,
        _acp: &Arc<dyn acp::DocumentACP>,
        _scope: &acp::ReadAccessScope,
    ) -> Option<Box<dyn acp::ReadAccessSession>> {
        None
    }

    async fn close(&mut self) -> QueryResult<()> {
        Ok(())
    }
}

/// Fetcher that delegates normally until `armed` is enabled, then fails or hangs
/// raw streams while counting every raw admission attempt and any Volcano
/// fallback read.
struct FaultInjectingFetcher {
    inner: LensedAutoCommitFetcher,
    fault: Arc<std::sync::atomic::AtomicU8>,
    fallback_reads: Arc<AtomicUsize>,
    raw_attempts: Arc<AtomicUsize>,
}

const FAULT_OFF: u8 = 0;
const FAULT_ERROR: u8 = 1;
const FAULT_HANG: u8 = 2;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for FaultInjectingFetcher {
    async fn get_all(&self, collection_name: &str) -> QueryResult<Vec<Document>> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.get_all(collection_name).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> QueryResult<Vec<(Document, bool)>> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .get_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> QueryResult<Box<dyn DocStream>> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> QueryResult<Box<dyn DocStream>> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn get_by_ids(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> QueryResult<FetchByIdsResult> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.get_by_ids(collection_name, doc_ids).await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> QueryResult<Vec<Document>> {
        self.fallback_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .get_by_field_value(collection_name, field_name, value)
            .await
    }

    async fn open_raw_collection_stream(
        &self,
        collection_name: &str,
        expected_version_id: &str,
        show_deleted: bool,
        need_doc_id: bool,
        limit_hint: Option<usize>,
    ) -> QueryResult<Option<Box<dyn RawDocStream>>> {
        self.raw_attempts.fetch_add(1, Ordering::Relaxed);
        match self.fault.load(Ordering::Relaxed) {
            FAULT_ERROR => Ok(Some(Box::new(FaultyRawStream {
                mode: FaultMode::Error,
            }))),
            FAULT_HANG => Ok(Some(Box::new(FaultyRawStream {
                mode: FaultMode::Hang,
            }))),
            _ => {
                self.inner
                    .open_raw_collection_stream(
                        collection_name,
                        expected_version_id,
                        show_deleted,
                        need_doc_id,
                        limit_hint,
                    )
                    .await
            }
        }
    }
}

#[test]
fn remembered_query_propagates_execution_and_timeout_errors_without_fallback() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(&RequestContext::ambient(), "type Item { name: String }")
            .await
            .unwrap()
            .remove(0);
        let mut doc = Document::new(version);
        doc.set("name", NormalValue::String("one".to_owned()))
            .unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Item", doc)
            .await
            .unwrap();

        let fault = Arc::new(std::sync::atomic::AtomicU8::new(FAULT_OFF));
        let fallback_reads = Arc::new(AtomicUsize::new(0));
        let raw_attempts = Arc::new(AtomicUsize::new(0));
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_provider(
            FaultInjectingFetcher {
                inner: LensedAutoCommitFetcher::new(db.clone()),
                fault: fault.clone(),
                fallback_reads: fallback_reads.clone(),
                raw_attempts: raw_attempts.clone(),
            },
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_sagax(rt.clone())
        .with_query_timeout(1);

        let query = "query { Item { name } }";
        let first = runner.execute(QueryRequest::new(query)).await;
        assert!(!first.has_errors(), "{:?}", first.errors);
        assert_eq!(rt.remembered_len(), 1);
        assert_eq!(fallback_reads.load(Ordering::Relaxed), 0);

        let attempts_before = raw_attempts.load(Ordering::Relaxed);

        // 1. Execution error inside remembered query must propagate immediately,
        // from exactly one raw admission: a second attempt is the retry this
        // test exists to rule out.
        fault.store(FAULT_ERROR, Ordering::Relaxed);
        let err_resp = runner.execute(QueryRequest::new(query)).await;
        assert!(
            err_resp.has_errors(),
            "remembered execution error was swallowed"
        );
        assert!(
            err_resp.errors[0]
                .message
                .contains("injected raw stream failure"),
            "unexpected error: {:?}",
            err_resp.errors
        );
        assert_eq!(
            fallback_reads.load(Ordering::Relaxed),
            0,
            "remembered execution error must not fall back to Volcano"
        );
        assert_eq!(
            raw_attempts.load(Ordering::Relaxed) - attempts_before,
            1,
            "a failed remembered request opens exactly one raw stream, so an \
             error-swallowing path that re-runs the query cannot pass"
        );

        // 2. Timeout inside remembered query must propagate immediately, once.
        let attempts_before = raw_attempts.load(Ordering::Relaxed);
        fault.store(FAULT_HANG, Ordering::Relaxed);
        let timeout_resp = runner.execute(QueryRequest::new(query)).await;
        assert!(
            timeout_resp.has_errors(),
            "remembered timeout was swallowed"
        );
        assert!(
            timeout_resp.errors[0].message.contains("timed out"),
            "unexpected timeout error: {:?}",
            timeout_resp.errors
        );
        assert_eq!(
            fallback_reads.load(Ordering::Relaxed),
            0,
            "remembered timeout must not re-run the query from scratch"
        );
        assert_eq!(
            raw_attempts.load(Ordering::Relaxed) - attempts_before,
            1,
            "a timed-out remembered request opens exactly one raw stream"
        );
    })
    .unwrap();
}

/// A transaction context whose fetcher is the test's fault injector: the
/// registry path answers through `TxnTurn::context().doc_fetcher()`, so this
/// is where `answer_remembered` opens its raw stream.
struct FaultFetcherContext {
    fetcher: Arc<dyn DocFetcher>,
}

impl query::txn::TransactionContext for FaultFetcherContext {
    fn id(&self) -> &str {
        "remembered-registry-turn"
    }

    fn is_readonly(&self) -> bool {
        true
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        self.fetcher.clone()
    }
}

/// A registry that runs every read job on one shared turn over
/// [`FaultFetcherContext`], the way `DbTransactionRegistry` runs a standalone
/// query on a transaction of its own. Explicit transactions are not supported.
struct FaultFetcherRegistry {
    context: Arc<FaultFetcherContext>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl query::txn::TransactionRegistry for FaultFetcherRegistry {
    fn abandon(&self, _handle: &query::txn::TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> QueryResult<query::txn::TransactionHandle> {
        Err(QueryError::Transaction(TransactionError::not_supported(
            "explicit transactions are not supported in this test",
        )))
    }

    async fn commit(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(QueryError::Transaction(TransactionError::not_supported(
            "explicit transactions are not supported in this test",
        )))
    }

    async fn discard(&self, _handle: &query::txn::TransactionHandle) -> QueryResult<()> {
        Err(QueryError::Transaction(TransactionError::not_supported(
            "explicit transactions are not supported in this test",
        )))
    }

    async fn read_erased(
        &self,
        _timeout: Option<Duration>,
        job: query::txn::TxnJob<query::txn::TxnOutput>,
    ) -> QueryResult<query::txn::TxnOutput> {
        let mut turn = query::txn::SharedTurn(Arc::new(FaultFetcherContext {
            fetcher: self.context.fetcher.clone(),
        }));
        Ok(job(&mut turn).await)
    }
}

#[test]
fn registry_remembered_query_propagates_errors_without_fallback() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::open_from_arc(store).await.unwrap());
        let version = db
            .add_collection(&RequestContext::ambient(), "type Item { name: String }")
            .await
            .unwrap()
            .remove(0);
        let mut doc = Document::new(version);
        doc.set("name", NormalValue::String("one".to_owned()))
            .unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Item", doc)
            .await
            .unwrap();

        let fault = Arc::new(std::sync::atomic::AtomicU8::new(FAULT_OFF));
        let fallback_reads = Arc::new(AtomicUsize::new(0));
        let raw_attempts = Arc::new(AtomicUsize::new(0));
        let injector = || FaultInjectingFetcher {
            inner: LensedAutoCommitFetcher::new(db.clone()),
            fault: fault.clone(),
            fallback_reads: fallback_reads.clone(),
            raw_attempts: raw_attempts.clone(),
        };
        let context = Arc::new(FaultFetcherContext {
            fetcher: Arc::new(injector()),
        });
        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_arc_registry_and_provider(
            injector(),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(FaultFetcherRegistry {
                context: context.clone(),
            }),
        )
        .with_sagax(rt.clone())
        .with_query_timeout(1);

        let query = "query { Item { name } }";
        let first = runner.execute(QueryRequest::new(query)).await;
        assert!(!first.has_errors(), "{:?}", first.errors);
        assert_eq!(
            rt.remembered_len(),
            1,
            "the registry path must remember the query it ran"
        );
        // From here every read counts, so a fallback past the remembered
        // answer shows up as a read that was not there before.
        let fallback_before = fallback_reads.load(Ordering::Relaxed);

        // The next request is answered by `answer_remembered` on the
        // registry's turn, through the context's fetcher. Its error must
        // propagate: a fallback would read the collection the long way and
        // answer the row.
        let attempts_before = raw_attempts.load(Ordering::Relaxed);
        fault.store(FAULT_ERROR, Ordering::Relaxed);
        let err_resp = runner.execute(QueryRequest::new(query)).await;
        assert!(
            err_resp.has_errors(),
            "a remembered execution error was swallowed: {:?}",
            err_resp.data
        );
        assert!(
            err_resp.errors[0]
                .message
                .contains("injected raw stream failure"),
            "unexpected error: {:?}",
            err_resp.errors
        );
        assert_eq!(
            fallback_reads.load(Ordering::Relaxed),
            fallback_before,
            "a remembered execution error must not fall back to the long path"
        );
        assert_eq!(
            raw_attempts.load(Ordering::Relaxed) - attempts_before,
            1,
            "a failed remembered request opens exactly one raw stream, so an \
             error-swallowing path that re-runs the query cannot pass"
        );

        // A timeout inside the remembered read propagates the same way.
        let attempts_before = raw_attempts.load(Ordering::Relaxed);
        fault.store(FAULT_HANG, Ordering::Relaxed);
        let timeout_resp = runner.execute(QueryRequest::new(query)).await;
        assert!(
            timeout_resp.has_errors(),
            "a remembered timeout was swallowed: {:?}",
            timeout_resp.data
        );
        assert!(
            timeout_resp.errors[0].message.contains("timed out"),
            "unexpected timeout error: {:?}",
            timeout_resp.errors
        );
        assert_eq!(
            fallback_reads.load(Ordering::Relaxed),
            fallback_before,
            "a remembered timeout must not re-run the query from scratch"
        );
        assert_eq!(
            raw_attempts.load(Ordering::Relaxed) - attempts_before,
            1,
            "a timed-out remembered request opens exactly one raw stream"
        );
    })
    .unwrap();
}

#[test]
fn p2p_compiled_query_catalog_excludes_protected_view_chunk_and_embedded_collections() {
    workers::block_on(async {
        let (db, _acp, policy_id) = open_db_with_acp().await;
        let public = db
            .add_collection(
                &RequestContext::ambient(),
                "type PublicItem { name: String }",
            )
            .await
            .unwrap()
            .remove(0);

        let private_sdl = format!(
            r#"type PrivateItem @policy(id: "{policy_id}", resource: "secrets") {{ name: String }}"#
        );
        let private = db
            .add_collection(
                &RequestContext::ambient().with_identity(Some(owner_did().to_string())),
                &private_sdl,
            )
            .await
            .unwrap()
            .remove(0);

        let embedded_sdl = r#"
            interface EmbeddedChild { label: String }
            type Holder implements EmbeddedChild { label: String }
        "#;
        let embedded_cols = db
            .add_collection(&RequestContext::ambient(), embedded_sdl)
            .await
            .unwrap();
        let embedded_only = embedded_cols
            .iter()
            .find(|c| c.is_embedded_only)
            .expect("embedded-only collection")
            .clone();

        let article_cols = db
            .add_collection(
                &RequestContext::ambient(),
                "type Article { title: String body: String @chunk(maxChars: 64) }",
            )
            .await
            .unwrap();
        let chunk_col = article_cols
            .iter()
            .find(|c| c.chunk_of.is_some())
            .expect("chunk child collection")
            .clone();

        let registry = DbTransactionRegistry::new(db.clone());
        let view_col = registry
            .add_view(
                &RequestContext::ambient(),
                "PublicItem { name }",
                "type PublicView { name: String }",
                None,
                query::limits::QueryLimits::default(),
            )
            .await
            .unwrap()
            .remove(0);
        assert!(view_col.query.is_some());

        let handle =
            CompiledQueries::start(&db, CompiledQueryOptions::default().with_sharing(true))
                .await
                .unwrap();
        let rt = handle.runtime();

        assert!(
            rt.has_binding(&public.version_id),
            "plain public collection must be registered"
        );
        assert!(
            rt.has_binding(&private.version_id),
            "policy-protected collection is registered for AccessGate-compiled queries"
        );
        assert!(
            !rt.has_binding(&embedded_only.version_id),
            "embedded-only collection must be excluded from compiled-query catalog"
        );
        assert!(
            !rt.has_binding(&chunk_col.version_id),
            "chunk collection must be excluded from compiled-query catalog"
        );
        assert!(
            !rt.has_binding(&view_col.version_id),
            "view collection must be excluded from compiled-query catalog"
        );

        // Craft a valid plan for the policy-protected collection on a rogue runtime
        // (by stripping policy before lowering) and offer it to the peer inbox:
        // because PrivateItem requires a valid AccessGate in `peer_plan_respects_policies`,
        // the ungated plan must be refused.
        let mut stripped_private = private.clone();
        stripped_private.policy = None;
        let stripped_arc = Arc::new(stripped_private);
        let rogue = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let plan_bytes = rogue
            .lower_query_plan_bytes("query { PrivateItem { name } }", &stripped_arc)
            .unwrap()
            .expect("stripped plan lowers");
        let message = encode_shared_plan(&plan_bytes).unwrap();

        let ends = handle.share().expect("sharing is enabled");
        assert!(ends.inbox.offer(&message));
        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.stats().refused == 0 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for peer plan refusal: {:?}",
                handle.stats()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            handle.stats().received,
            0,
            "policy-protected collection plan from peer must never be accepted"
        );
    })
    .unwrap();
}

/// In-memory lens store whose forward transform adds `100` to `score` and whose
/// inverse transform subtracts `100`, so a read on a reactivated root version
/// distinguishes inverse-migrated values from raw stored bytes.
#[derive(Default)]
struct ScoreOffsetLens {
    ids: regolith::sync::HopscotchMap<lens::TransformId, (), rapidhash::fast::RandomState>,
}

#[async_trait]
impl lens::TransformStore for ScoreOffsetLens {
    fn new_isolated_store(&self) -> Arc<dyn lens::TransformStore> {
        Arc::new(Self::default())
    }

    async fn add(&self, config: lens::LensConfig) -> lens::Result<lens::TransformId> {
        let id = lens::TransformId::new(format!("score-offset-{}", config.lenses.len()));
        self.ids.insert(id.clone(), ());
        Ok(id)
    }

    async fn add_with_id(
        &self,
        id: lens::TransformId,
        _config: lens::LensConfig,
    ) -> lens::Result<()> {
        self.ids.insert(id, ());
        Ok(())
    }

    async fn list(&self) -> lens::Result<rapidhash::RapidHashMap<String, Vec<lens::LensModule>>> {
        Ok(rapidhash::RapidHashMap::default())
    }

    fn transform(
        &self,
        id: &lens::TransformId,
        docs: lens::LensDocStream,
    ) -> lens::Result<lens::LensDocResultStream> {
        use futures::StreamExt;
        if !self.has_transform(id) {
            return Err(lens::Error::TransformNotFound(id.to_string()));
        }
        Ok(Box::pin(docs.map(|mut doc| {
            if let Some(score) = doc.get("score").and_then(serde_json::Value::as_i64) {
                doc.insert("score".to_owned(), serde_json::json!(score + 100));
            }
            Ok(doc)
        })))
    }

    fn inverse(
        &self,
        id: &lens::TransformId,
        docs: lens::LensDocStream,
    ) -> lens::Result<lens::LensDocResultStream> {
        use futures::StreamExt;
        if !self.has_transform(id) {
            return Err(lens::Error::TransformNotFound(id.to_string()));
        }
        Ok(Box::pin(docs.map(|mut doc| {
            if let Some(score) = doc.get("score").and_then(serde_json::Value::as_i64) {
                doc.insert("score".to_owned(), serde_json::json!(score - 100));
            }
            Ok(doc)
        })))
    }

    fn has_transform(&self, id: &lens::TransformId) -> bool {
        self.ids.contains_key(id)
    }

    async fn remove(&self, id: &lens::TransformId) -> lens::Result<()> {
        self.ids.remove(id);
        Ok(())
    }
}

#[test]
fn reactivated_root_version_with_inverse_lens_declines_raw_stream_and_runs_inverse() {
    workers::block_on(async {
        let mut raw = DB::open_from_arc(Arc::new(RegolithStore::in_memory().unwrap()))
            .await
            .unwrap();
        raw.set_lens_store(Arc::new(ScoreOffsetLens::default()));
        let db = Arc::new(raw);

        let v1 = db
            .add_collection(
                &RequestContext::ambient(),
                "type Item { name: String, score: Int @index }",
            )
            .await
            .unwrap()
            .remove(0);
        let v1_id = v1.version_id.clone();

        db.patch_collection(
            &RequestContext::ambient(),
            r#"[{"op":"add","path":"/Item/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let v2 = db.get_collection("Item").unwrap().unwrap();
        let v2_id = v2.version_id().to_owned();
        assert_ne!(v1_id, v2_id);

        db.set_migration(
            lens::LensConfig::new(
                &v1_id,
                &v2_id,
                lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ),
            None,
        )
        .await
        .unwrap();

        // Write a document at v2 with score = 150.
        let mut doc = Document::new(v2.schema().clone());
        doc.set("name", NormalValue::String("alpha".to_owned()))
            .unwrap();
        doc.set("score", NormalValue::Int(150)).unwrap();
        doc.set("note", NormalValue::String("written-at-v2".to_owned()))
            .unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Item", doc)
            .await
            .unwrap();

        // Reactivate the root version v1: its own `previous_version` is `None`,
        // while the newer v2 version holds the `previous_version -> v1` transform.
        db.set_active_collection_version(&v1_id).await.unwrap();
        let active = db.get_collection("Item").unwrap().unwrap();
        assert_eq!(active.version_id(), v1_id);
        assert!(
            active.schema().previous_version.is_none(),
            "reactivated root version must have no previous_version link of its own"
        );

        let rt = Arc::new(SagaxRuntime::new(SagaxConfig::default()).unwrap());
        let runner = QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_sagax(rt.clone());

        let resp = runner
            .execute(QueryRequest::new("query { Item { name score } }"))
            .await;
        assert!(!resp.has_errors(), "{:?}", resp.errors);
        assert_eq!(
            resp.data,
            Some(serde_json::json!({
                "Item": [{ "name": "alpha", "score": 50 }]
            })),
            "reading reactivated root v1 must return the inverse-migrated score (150 - 100 = 50), not raw bytes"
        );
        assert_eq!(
            rt.stats().answered,
            0,
            "fused path must decline so the inverse lens runs on v2 documents"
        );

        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        assert!(
            fetcher
                .open_raw_collection_stream("Item", &v1_id, false, false, None)
                .await
                .unwrap()
                .is_none(),
            "raw collection stream must decline a reactivated root version reached by an inverse lens"
        );
        let index_params = IndexScanParams {
            index_name: active.schema().indexes[0].name.clone(),
            scan_type: IndexScanType::ExactMatch {
                values: vec![NormalValue::Int(50)],
            },
            limit: None,
            offset: 0,
            value_filter: None,
            cursor_seek: None,
        };
        assert!(
            fetcher
                .open_raw_index_stream("Item", &v1_id, &index_params, false, false, None)
                .await
                .unwrap()
                .is_none(),
            "raw index stream must decline a reactivated root version reached by an inverse lens"
        );
    })
    .unwrap();
}
