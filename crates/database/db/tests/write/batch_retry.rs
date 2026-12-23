use crate::common::schema::{parsed, test_collection, TEST_COLLECTION_SDL};
use acp::{DocumentACP, Identity};
use async_trait::async_trait;
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use events::{Bus, ChannelBus, EventName};
use query::{DocFetcher, DocMutator, QueryExecutor, QueryRequest};
use regolith::sync::Mutex;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::{future::Future, pin::Pin};
use storage::corekv::{RetryAttempt, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture};
use storage::{RegolithStore, Result, Store, Txn};

const ACP_PERMISSION_KEY: &[u8] = b"batch-retry-acp-permission";

/// A remote-provider stand-in: it delegates storage to local ACP memory but
/// deliberately disables transaction binding so registrations only happen in
/// the post-commit ordered hook.
struct RemoteRegistrationAcp {
    inner: Arc<acp::LocalDocumentACP>,
    registrations: AtomicUsize,
}

#[async_trait]
impl DocumentACP for RemoteRegistrationAcp {
    fn supports_transactions(&self) -> bool {
        false
    }

    async fn register_doc_object(
        &self,
        identity: &identity::Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.registrations.fetch_add(1, Ordering::SeqCst);
        self.inner
            .register_doc_object(identity, policy_id, resource_name, doc_id, &[])
            .await
    }

    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        self.inner
            .is_doc_registered(policy_id, resource_name, doc_id)
            .await
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: acp::DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<bool> {
        self.inner
            .check_doc_access(identity, permission, policy_id, resource_name, doc_id)
            .await
    }

    async fn add_actor_relationship(
        &self,
        requestor: &identity::Did,
        target: &identity::Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> acp::Result<bool> {
        self.inner
            .add_actor_relationship(
                requestor,
                target,
                policy_id,
                collection_id,
                doc_id,
                relation,
                managing_relations,
            )
            .await
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &identity::Did,
        target: &identity::Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> acp::Result<bool> {
        self.inner
            .delete_actor_relationship(
                requestor,
                target,
                policy_id,
                collection_id,
                doc_id,
                relation,
                managing_relations,
            )
            .await
    }

    async fn unregister_doc_object(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> acp::Result<()> {
        self.inner
            .unregister_doc_object(policy_id, resource_name, doc_id)
            .await
    }
}

struct RevokeAfterAttemptRead {
    store: Arc<RegolithStore>,
    view: Option<datastore::NamespaceView>,
    revoked: Arc<AtomicBool>,
    permission_checks: Arc<AtomicUsize>,
    attempt_reads: Arc<AtomicUsize>,
}

impl RevokeAfterAttemptRead {
    async fn read_permission(&self) -> acp::Result<Option<bytes::Bytes>> {
        if let Some(view) = &self.view {
            self.attempt_reads.fetch_add(1, Ordering::SeqCst);
            return view
                .get(ACP_PERMISSION_KEY)
                .await
                .map_err(|error| acp::Error::Storage(error.to_string()));
        }
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 990_002, true)
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))?;
        txn.acpstore()
            .get(ACP_PERMISSION_KEY)
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))
    }

    async fn revoke_outside_attempt(&self) -> acp::Result<()> {
        let txn = datastore::BasicTxn::new(self.store.as_ref(), 990_001, false)
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))?;
        txn.acpstore()
            .set(ACP_PERMISSION_KEY, b"deny")
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))?;
        txn.commit()
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for RevokeAfterAttemptRead {
    fn supports_transactions(&self) -> bool {
        true
    }

    fn bind_transaction(&self, view: datastore::NamespaceView) -> Option<Arc<dyn DocumentACP>> {
        Some(Arc::new(Self {
            store: self.store.clone(),
            view: Some(view),
            revoked: self.revoked.clone(),
            permission_checks: self.permission_checks.clone(),
            attempt_reads: self.attempt_reads.clone(),
        }))
    }

    fn unregistered_documents_are_public(&self) -> bool {
        false
    }

    async fn register_doc_object(
        &self,
        _identity: &identity::Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        let value = self.read_permission().await?;
        Ok(value.is_some())
    }

    async fn get_doc_owner(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<Option<identity::Did>> {
        Ok(None)
    }

    async fn check_doc_access(
        &self,
        _identity: &Identity,
        permission: acp::DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        self.permission_checks.fetch_add(1, Ordering::SeqCst);
        let value = self.read_permission().await?;
        // Keep read access so a revoked update is an explicit denial,
        // rather than the documented empty result for an invisible document.
        let allowed = permission == acp::DocumentPermission::Read
            || value.is_some_and(|value| value.as_ref() == b"allow");
        if allowed && self.view.is_some() && !self.revoked.swap(true, Ordering::SeqCst) {
            self.revoke_outside_attempt().await?;
        }
        Ok(allowed)
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &identity::Did,
        _target: &identity::Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &identity::Did,
        _target: &identity::Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct ConflictStore {
    inner: RegolithStore,
    attempts: Arc<AtomicUsize>,
    raced: Arc<AtomicBool>,
    /// Set once the test wants the conflict: setup attempts pass through.
    armed: Arc<AtomicBool>,
    attempt_ids: Arc<Mutex<Vec<Vec<String>>>>,
    race_operation: Arc<Mutex<Option<RaceOperation>>>,
}

impl ConflictStore {
    /// Arms the one-shot conflict for the next engine attempt and forgets the
    /// setup's attempts, so a test's counts are its request's own.
    async fn rearm(&self) {
        self.raced.store(false, Ordering::SeqCst);
        self.attempts.store(0, Ordering::SeqCst);
        self.attempt_ids.lock().await.clear();
        self.armed.store(true, Ordering::SeqCst);
    }
}

type RaceOperation =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

impl storage::corekv::private::Sealed for ConflictStore {}

#[async_trait]
impl Store for ConflictStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }
    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }
    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, RetryAttemptError> {
        struct InjectConflict {
            store: RegolithStore,
            attempts: Arc<AtomicUsize>,
            raced: Arc<AtomicBool>,
            armed: Arc<AtomicBool>,
            attempt_ids: Arc<Mutex<Vec<Vec<String>>>>,
            race_operation: Arc<Mutex<Option<RaceOperation>>>,
            inner: RetryAttempt,
        }
        impl RetryAttemptFn for InjectConflict {
            fn run<'a>(
                &'a mut self,
                txn: &'a mut dyn storage::corekv::RetryTxn,
            ) -> RetryAttemptFuture<'a> {
                Box::pin(async move {
                    let inject =
                        self.armed.load(Ordering::SeqCst) && !self.raced.load(Ordering::SeqCst);
                    if inject {
                        txn.get(b"batch-conflict").await?;
                        txn.set(b"batch-conflict", b"loser").await?;
                    }
                    let result = self.inner.run(txn).await?;
                    // An input miss aborts before commit. Only spend the
                    // one-shot conflict on a committable attempt.
                    if inject && !self.raced.swap(true, Ordering::SeqCst) {
                        let race = self.race_operation.lock().await.take();
                        if let Some(write) = race {
                            write().await?;
                        }
                        let mut winner = self.store.new_txn(false).await?;
                        winner.set(b"batch-conflict", b"winner").await?;
                        winner.commit().await?;
                    }
                    self.attempts.fetch_add(1, Ordering::SeqCst);
                    if let Some(value) = result.downcast_ref::<serde_json::Value>() {
                        let mut ids = Vec::new();
                        collect_doc_ids(value, &mut ids);
                        self.attempt_ids.lock().await.push(ids);
                    }
                    Ok(result)
                })
            }
        }
        self.inner
            .transact_retry(
                options,
                Box::new(InjectConflict {
                    store: self.inner.clone(),
                    attempts: self.attempts.clone(),
                    raced: self.raced.clone(),
                    attempt_ids: self.attempt_ids.clone(),
                    race_operation: self.race_operation.clone(),
                    armed: self.armed.clone(),
                    inner: attempt,
                }),
            )
            .await
    }
    async fn close(&self) -> Result<()> {
        self.inner.close().await
    }
}

fn collect_doc_ids(value: &serde_json::Value, ids: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(id) = map.get("_docID").and_then(serde_json::Value::as_str) {
                ids.push(id.to_owned());
            }
            for child in map.values() {
                collect_doc_ids(child, ids);
            }
        }
        serde_json::Value::Array(values) => {
            for child in values {
                collect_doc_ids(child, ids);
            }
        }
        _ => {}
    }
}

#[test]
fn implicit_batch_replays_atomically_inside_engine_attempt() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(false)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        let mut db = DB::new(store.clone()).unwrap();
        db.set_event_bus(bus.clone());
        let db = Arc::new(db);
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .unwrap();
        // The setup add runs in its own engine-retried transaction and consumes
        // the one-shot conflict, so arm it again for the request under test.
        store.rearm().await;

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));
        let request = QueryRequest::new(
            r#"mutation {
            first: add_TestDoc(input: {x: 1}) { _docID }
            second: add_TestDoc(input: {x: 2}) { _docID }
        }"#,
        );
        let prepared = runner.prepare_request(&request).await.unwrap();
        assert!(
            prepared.is_some(),
            "a top-level batch must be request-prepared"
        );
        let mut events = bus.subscribe(&[EventName::Update]);
        let response = runner.execute_prepared(request, prepared).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(store.attempts.load(Ordering::SeqCst), 2);
        let mut returned = {
            let attempt_ids = store.attempt_ids.lock().await;
            assert_eq!(attempt_ids.len(), 2);
            assert_eq!(attempt_ids[0], attempt_ids[1]);
            attempt_ids[1].clone()
        };
        assert_eq!(returned.len(), 2);
        let mut doc_events = Vec::new();
        for _ in 0..2 {
            let event = workers::timeout(std::time::Duration::from_secs(1), events.recv())
                .await
                .expect("winner event arrives")
                .expect("subscription remains open");
            doc_events.push(event.as_update().unwrap().doc_id.clone());
        }
        doc_events.sort();
        returned.sort();
        assert_eq!(doc_events, returned);
        assert!(
            events.try_recv().is_err(),
            "losing attempt must publish no events"
        );

        let docs = LensedAutoCommitFetcher::new(db)
            .get_all("TestDoc")
            .await
            .unwrap();
        assert_eq!(docs.len(), 2, "the whole batch commits atomically");
    })
    .unwrap()
}

#[test]
fn atomic_executor_rechecks_and_sees_its_own_writes_after_a_commit_conflict() {
    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    workers::block_on(async {
        let store = ConflictStore {
            inner: RegolithStore::in_memory().unwrap(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(false)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let db = Arc::new(DB::new(store.clone()).unwrap());
        let context = defra_core::RequestContext::ambient();
        db.add_collection(&context, TEST_COLLECTION_SDL)
            .await
            .unwrap();
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));
        let rival = db.clone();
        *store.race_operation.lock().await = Some(Arc::new(move || {
            let db = rival.clone();
            Box::pin(async move {
                db::write::autocommit::AutoCommitMutator::new(db)
                    .create(
                        "TestDoc",
                        document::Document::from_json_str(r#"{"x": 7}"#, test_collection())
                            .unwrap(),
                    )
                    .await
                    .map_err(|error| storage::Error::Other(error.to_string()))?;
                Ok(())
            })
        }));
        store.rearm().await;

        let operation: query::executor::AtomicOperation = Arc::new(|attempt| {
            Box::pin(async move {
                let checked = |response: query::QueryResponse| {
                    if let Some(error) = response.errors.first() {
                        return Err(query::QueryError::execution(error.message.clone()));
                    }
                    Ok(response.data.unwrap())
                };
                // The first attempt sees its own insert on the second lookup.
                // On replay the competing writer already owns the matching key.
                let lookup = || attempt.execute(QueryRequest::new("{ TestDoc { x } }"));
                let before = checked(lookup().await)?;
                if before["TestDoc"] != serde_json::json!([]) {
                    assert_eq!(before["TestDoc"], serde_json::json!([{"x":7}]));
                    return Ok(serde_json::json!({"add_TestDoc":[]}));
                }
                let created = attempt
                    .execute(QueryRequest::new(
                        "mutation { add_TestDoc(input: {x: 7}) { _docID } }",
                    ))
                    .await;
                let created = checked(created)?;
                let after = checked(lookup().await)?;
                assert_eq!(after["TestDoc"], serde_json::json!([{"x":7}]));
                Ok(created)
            })
        });
        let executor = query::pooled::PooledExecutor::new(Arc::new(runner), pool.clone());
        let result = executor.execute_atomic(context, operation).await.unwrap();
        // The two statement attempts plus the rival's autocommit.
        assert_eq!(store.attempts.load(Ordering::SeqCst), 3);
        let attempts = store.attempt_ids.lock().await;
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0].len(), 1);
        assert!(attempts[1].is_empty());
        assert_eq!(result, serde_json::json!({"add_TestDoc":[]}));
        drop(attempts);
        let docs = LensedAutoCommitFetcher::new(db)
            .get_all("TestDoc")
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}

#[test]
fn implicit_single_update_is_prepared_for_engine_owned_retry() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(true)),
            armed: Arc::new(AtomicBool::new(true)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
        };
        let store_db = Arc::new(DB::new(store.clone()).unwrap());
        store_db
            .add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .unwrap();
        let created = db::write::autocommit::AutoCommitMutator::new(store_db.clone())
            .create(
                "TestDoc",
                document::Document::from_json_str(r#"{"x": 1}"#, test_collection()).unwrap(),
            )
            .await
            .unwrap();
        let race_db = store_db.clone();
        let race_doc_id = created.doc_id.clone();
        *store.race_operation.lock().await = Some(Arc::new(move || {
            let db = race_db.clone();
            let doc_id = race_doc_id.clone();
            Box::pin(async move {
                let mutator = db::write::autocommit::AutoCommitMutator::new(db);
                let mut doc = mutator
                    .get_for_update("TestDoc", &doc_id)
                    .await
                    .map_err(|error| storage::Error::Other(error.to_string()))?
                    .ok_or_else(|| storage::Error::Other("test document disappeared".into()))?;
                doc.set("x", 3_i64).unwrap();
                mutator
                    .update(
                        "TestDoc",
                        doc,
                        rapidhash::RapidHashSet::from_iter(["x".to_string()]),
                    )
                    .await
                    .map_err(|error| storage::Error::Other(error.to_string()))?;
                Ok(())
            })
        }));

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(store_db.clone()),
            DbCollectionProvider::new_arc(store_db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            store_db.clone(),
        )));
        let mut request = QueryRequest::new(
            r#"mutation { update_TestDoc(filter: {x: {_eq: 1}}, input: {x: 2}) { _docID x } }"#,
        );
        request.identity = Some(identity::Did::new("did:key:z6Mkalice").unwrap());
        let prepared = runner.prepare_request(&request).await.unwrap();
        assert!(
            prepared
                .as_ref()
                .is_some_and(|prepared| prepared.engine_managed_retry),
            "single implicit mutations must use the engine-owned retry boundary"
        );

        store.attempts.store(0, Ordering::SeqCst);
        store.raced.store(false, Ordering::SeqCst);
        let response = runner.execute_prepared(request, prepared).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        // Counts include the injected concurrent update as well as the two
        // complete request-attempt bodies.
        assert_eq!(store.attempts.load(Ordering::SeqCst), 3);
        {
            let attempt_ids = store.attempt_ids.lock().await;
            assert_eq!(attempt_ids.len(), 2);
            assert_eq!(attempt_ids[0], vec![created.doc_id.to_string()]);
            assert!(
                attempt_ids[1].is_empty(),
                "selection must rerun on fresh snapshot"
            );
        }
        assert!(response.data.unwrap()["update_TestDoc"]
            .as_array()
            .unwrap()
            .is_empty());
        let final_doc = db::write::autocommit::AutoCommitMutator::new(store_db)
            .get_for_update("TestDoc", &created.doc_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(final_doc.get("x"), Some(&document::NormalValue::Int(3)));
    })
    .unwrap()
}

#[test]
fn direct_mutation_api_replays_atomically_inside_engine_attempt() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(false)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        let mut db = DB::new(store.clone()).unwrap();
        db.set_event_bus(bus.clone());
        let db = Arc::new(db);
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .unwrap();
        // The setup add runs in its own engine-retried transaction and consumes
        // the one-shot conflict, so arm it again for the request under test.
        store.rearm().await;

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));
        let mut events = bus.subscribe(&[EventName::Update]);
        let response = runner
            .execute_mutation_with_identity_and_vars(
                r#"mutation {
                first: add_TestDoc(input: {x: 1}) { _docID }
                second: add_TestDoc(input: {x: 2}) { _docID }
            }"#,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(response.is_object());
        assert_eq!(store.attempts.load(Ordering::SeqCst), 2);
        let mut returned = {
            let attempt_ids = store.attempt_ids.lock().await;
            assert_eq!(attempt_ids.len(), 2);
            assert_eq!(attempt_ids[0], attempt_ids[1]);
            attempt_ids[1].clone()
        };
        assert_eq!(returned.len(), 2);
        let mut doc_events = Vec::new();
        for _ in 0..2 {
            let event = workers::timeout(std::time::Duration::from_secs(1), events.recv())
                .await
                .expect("winner event arrives")
                .expect("subscription remains open");
            doc_events.push(event.as_update().unwrap().doc_id.clone());
        }
        doc_events.sort();
        returned.sort();
        assert_eq!(doc_events, returned);
        assert!(
            events.try_recv().is_err(),
            "losing attempt must publish no events"
        );

        let docs = LensedAutoCommitFetcher::new(db)
            .get_all("TestDoc")
            .await
            .unwrap();
        assert_eq!(docs.len(), 2, "the direct API batch commits atomically");
    })
    .unwrap()
}

#[test]
fn single_create_replays_after_engine_conflict_with_consistent_identity_and_cid() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(false)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let db = Arc::new(DB::new(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .unwrap();
        // The setup add consumes the arm; the create under test is the one
        // whose first commit must conflict.
        store.rearm().await;

        let result = db::write::autocommit::AutoCommitMutator::new(db.clone())
            .create(
                "TestDoc",
                document::Document::from_json_str(r#"{"x":7}"#, test_collection()).unwrap(),
            )
            .await
            .unwrap();

        assert!(
            store.raced.load(Ordering::SeqCst),
            "the first commit must conflict"
        );
        assert_eq!(result.document.id(), Some(&result.doc_id));
        let block = result.commit_block.expect("created document block");
        let cid = result.commit_cid.expect("created document CID");
        assert_eq!(
            cid,
            defra_core::block::generate_cid_from_bytes(&block).unwrap(),
            "returned CID must identify the exact returned block bytes"
        );
        assert!(
            !db::AutoCommitFetcher::new(db)
                .get_by_ids("TestDoc", &[result.doc_id.to_string()])
                .await
                .unwrap()
                .docs()
                .is_empty(),
            "the returned ID must resolve to the committed document"
        );
    })
    .unwrap()
}

#[test]
fn transactional_acp_revoke_conflicts_and_denies_batch_update() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(true)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let db = Arc::new(DB::new(store.clone()).unwrap());
        let sdl = r#"type TestDoc @policy(id: "policy", resource: "test-docs") { x: Int }"#;
        let collection = parsed(sdl);
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();

        let original = db::write::autocommit::AutoCommitMutator::new(db.clone())
            .create(
                "TestDoc",
                document::Document::from_json_str(r#"{"x":1}"#, collection.clone()).unwrap(),
            )
            .await
            .unwrap();
        let seed = datastore::BasicTxn::new(&inner, 990_000, false)
            .await
            .unwrap();
        seed.acpstore()
            .set(ACP_PERMISSION_KEY, b"allow")
            .await
            .unwrap();
        seed.commit().await.unwrap();

        let permission_checks = Arc::new(AtomicUsize::new(0));
        let attempt_reads = Arc::new(AtomicUsize::new(0));
        let acp: Arc<dyn DocumentACP> = Arc::new(RevokeAfterAttemptRead {
            store: Arc::new(inner.clone()),
            view: None,
            revoked: Arc::new(AtomicBool::new(false)),
            permission_checks: permission_checks.clone(),
            attempt_reads: attempt_reads.clone(),
        });
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )))
        .with_acp(acp);
        let mut request = QueryRequest::new(format!(
            r#"mutation {{ update_TestDoc(docID: "{}", input: {{x: 2}}) {{ _docID x }} }}"#,
            original.doc_id
        ));
        request.identity = Some(identity::Did::new("did:key:batch-reader").unwrap());
        let prepared = runner.prepare_request(&request).await.unwrap();
        // Count only the request attempts, excluding setup and preparation.
        store.attempts.store(0, Ordering::SeqCst);
        permission_checks.store(0, Ordering::SeqCst);
        let response = runner.execute_prepared(request, prepared).await;

        assert!(
            response.has_errors(),
            "revoked authorization must deny the retry: {:?}, checks={}, attempts={}",
            response.errors,
            permission_checks.load(Ordering::SeqCst),
            store.attempts.load(Ordering::SeqCst)
        );
        assert_eq!(store.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(permission_checks.load(Ordering::SeqCst), 4);
        assert!(attempt_reads.load(Ordering::SeqCst) >= 2);
        let docs = LensedAutoCommitFetcher::new(db)
            .get_all("TestDoc")
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].get("x"), Some(&document::NormalValue::Int(1)));
    })
    .unwrap()
}

#[test]
fn remote_acp_batch_replays_with_attempt_local_registration_projection() {
    workers::block_on(async {
        let inner = RegolithStore::in_memory().unwrap();
        let store = ConflictStore {
            inner: inner.clone(),
            attempts: Arc::new(AtomicUsize::new(0)),
            raced: Arc::new(AtomicBool::new(false)),
            attempt_ids: Arc::new(Mutex::new(Vec::new())),
            race_operation: Arc::new(Mutex::new(None)),
            armed: Arc::new(AtomicBool::new(false)),
        };
        let bus: Arc<dyn Bus> = Arc::new(ChannelBus::new());
        let mut db = DB::new(store.clone()).unwrap();
        db.set_event_bus(bus);
        let db = Arc::new(db);
        let owner =
            identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type TestDoc @policy(id: "policy1", resource: "test-docs") { x: Int }"#,
        )
        .await
        .unwrap();
        // The setup add runs in its own engine-retried transaction and consumes
        // the one-shot conflict, so arm it again for the request under test.
        store.rearm().await;
        let acp = Arc::new(RemoteRegistrationAcp {
            inner: Arc::new(acp::LocalDocumentACP::new(Arc::new(
                acp::MemoryAcpStore::new(),
            ))),
            registrations: AtomicUsize::new(0),
        });
        // A non-transactional provider is external: reads and writes go through
        // the gate of owed registrations, as every node wires it.
        db.set_document_acp(Arc::new(acp::ExternalDocumentAcp::new(
            acp.clone(),
            db.store().clone(),
        )));

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));
        let request = QueryRequest::new(
            r#"mutation {
            first: add_TestDoc(input: {x: 1}) { _docID }
            second: add_TestDoc(input: {x: 2}) { _docID }
        }"#,
        )
        .with_identity(Some(owner.clone()));
        let response =
            defra_core::current_identity::with_scoped_identity(Some(owner.to_string()), async {
                defra_core::signing::scope_request_bearer_token(
                    Some(owner.to_string()),
                    Some("batch-request-token".to_string()),
                    async {
                        let prepared = runner.prepare_request(&request).await.unwrap();
                        assert!(
                            prepared.is_some(),
                            "remote ACP batches are request-prepared"
                        );
                        defra_core::signing::scope_broadcast_creator_did(
                            Some(owner.to_string()),
                            runner.execute_prepared(request, prepared),
                        )
                        .await
                    },
                )
                .await
            })
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(store.attempts.load(Ordering::SeqCst), 2);
        let winner_ids = {
            let attempt_ids = store.attempt_ids.lock().await;
            assert_eq!(attempt_ids.len(), 2);
            assert_eq!(attempt_ids[0], attempt_ids[1]);
            attempt_ids[1].clone()
        };

        for id in winner_ids {
            assert!(
                acp.is_doc_registered("policy1", "test-docs", &id)
                    .await
                    .unwrap(),
                "only committed batch documents should be registered"
            );
        }
        assert_eq!(
            acp.registrations.load(Ordering::SeqCst),
            2,
            "only the winning commit's two registration hooks should run"
        );
    })
    .unwrap()
}

const CHUNKED_SDL: &str = r#"
    type Article {
        body: String @chunk(maxChars: 64)
    }
"#;

#[test]
fn a_chunked_create_mints_no_key_inside_its_attempt() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let kms = Arc::new(super::kms::CountingKms::default());
        db.set_kms(kms.clone());
        db.add_collection(&defra_core::RequestContext::ambient(), CHUNKED_SDL)
            .await
            .unwrap();
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));
        let body = (0..4)
            .map(|i| format!("Paragraph {i} is long enough to be a chunk of its own."))
            .collect::<Vec<_>>()
            .join("\\n\\n");
        let request = QueryRequest::new(format!(
            r#"mutation {{ add_Article(input: {{body: "{body}"}}, encrypt: true) {{ _docID }} }}"#
        ));
        let minted = || kms.0.load(Ordering::SeqCst);

        // Resolve inputs outside the attempt, as the node does.
        let mut prepared = runner.prepare_request(&request).await.unwrap();
        let mut inside = 0;
        let response = loop {
            let before = minted();
            let response = runner
                .execute_prepared(request.clone(), prepared.clone())
                .await;
            inside += minted() - before;
            match response.retry_input() {
                Some(input) => {
                    prepared = runner
                        .resolve_retry_input(&request, prepared.clone(), input)
                        .await
                        .unwrap();
                }
                None => break response,
            }
        };

        assert!(!response.has_errors(), "{:?}", response.errors);
        assert!(minted() > 2, "the chunks are encrypted too");
        assert_eq!(inside, 0, "a retried attempt would mint these again");
    })
    .unwrap()
}
