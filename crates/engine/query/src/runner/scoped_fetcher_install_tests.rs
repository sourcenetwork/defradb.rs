//! Every path the walk runs on installs the set it decided: a request whose
//! installed set is doctored to drop the collection it reads is refused on
//! each path. A path that stopped installing one answers with data here, so
//! removing an install point fails this module.
//!
//! The refusals are also checked for parity: the backstop's `AccessRefused`
//! and the walk's `not_authorized` carry the same message, the same
//! `invalid_request` flag and no code.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use async_trait::async_trait;
use defra_core::RequestContext;
use document::{DocID, Document};
use rapidhash::RapidHashSet;
use schema::CollectionVersion;

use super::executor::not_authorized;
use super::scoped_fetcher::DecidedCollections;
use super::QueryRunner;
use crate::error::{QueryError, TransactionError};
use crate::executor::{QueryExecutor, QueryRequest, QueryResponse, QueryResponseError};
use crate::fetcher::DocFetcher;
use crate::mutator::{
    CreateResult, DeleteResult, DocMutator, MutationBatch, MutationBatchController, UpdateResult,
};
use crate::prepared::PreparedMutations;
use crate::test_utils::{MockFetcher, MockTxnRegistry};
use crate::txn::{TransactionHandle, TransactionRegistry};
use acp::nac::NodePermission;

const REFUSAL: &str = "not authorized to perform operation. Permission: get-collection";

/// This module's doctor: the set a walk installs, with `Alpha` dropped and a
/// name the request never reads kept beside it, so the set is still enforced
/// and a read of `Alpha` is outside it. A walk with no set keeps none, as
/// every path does.
fn drop_alpha() -> Arc<super::BackstopDoctor> {
    Arc::new(|walked: Option<Arc<DecidedCollections>>| {
        walked.map(|_| {
            let mut narrowed = DecidedCollections::new();
            narrowed.insert("Phantom");
            Arc::new(narrowed.without("Alpha"))
        })
    })
}

/// A runner whose installed set is `Alpha` alone.
fn installed_alpha_only() -> QueryRunner<MockFetcher, OwnerRegistry> {
    let mut narrowed = DecidedCollections::new();
    narrowed.insert("Alpha");
    runner().with_backstop(Arc::new(narrowed))
}

/// A registry whose node arm grants nothing while every collection is the
/// caller's: the walk passes, the node-wide probe does not, so only the
/// backstop can refuse.
#[derive(Default)]
struct OwnerRegistry;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl TransactionRegistry for OwnerRegistry {
    fn abandon(&self, _handle: &TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> crate::Result<TransactionHandle> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn commit(&self, _handle: &TransactionHandle) -> crate::Result<()> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn discard(&self, _handle: &TransactionHandle) -> crate::Result<()> {
        Err(TransactionError::not_supported("transactions are not supported").into())
    }

    async fn check_node_access_as(
        &self,
        _context: &RequestContext,
        permission: NodePermission,
    ) -> crate::Result<()> {
        Err(TransactionError::operation(format!(
            "not authorized to perform operation. Permission: {}",
            permission.as_str()
        ))
        .into())
    }

    async fn check_collection_access_as(
        &self,
        _context: &RequestContext,
        _collection_id: &str,
        _permission: NodePermission,
    ) -> crate::Result<()> {
        Ok(())
    }
}

/// The three collections, with `Alpha` related to `Beta`, so a return
/// selection can reach a second collection.
fn collections() -> Vec<CollectionVersion> {
    crate::parse_sdl(
        r#"
        type Alpha {
            name: String
            beta: Beta @primary
        }

        type Beta {
            name: String
            alphas: [Alpha]
        }

        type Gamma {
            name: String
        }
        "#,
    )
    .unwrap()
}

/// The target's ID, so the relation a return selection follows has one.
fn beta_id() -> String {
    let mut doc = crate::test_utils::doc_from_json(r#"{"name":"Anna"}"#);
    doc.set_id(DocID::new_v0_from_seed("beta-install-point"));
    doc.id().unwrap().to_string()
}

fn alpha_doc() -> Document {
    let mut doc = crate::test_utils::doc_from_json(&format!(
        r#"{{"name":"Anna","_betaID":"{}"}}"#,
        beta_id()
    ));
    doc.set_id(DocID::new_v0_from_seed("alpha-install-point"));
    doc
}

fn alpha_id() -> String {
    alpha_doc().id().unwrap().to_string()
}

fn fetcher() -> MockFetcher {
    let fetcher = MockFetcher::new();
    fetcher.add_doc("Alpha", alpha_doc());
    let mut beta = crate::test_utils::doc_from_json(r#"{"name":"Anna"}"#);
    beta.set_id(DocID::new_v0_from_seed("beta-install-point"));
    fetcher.add_doc("Beta", beta);
    fetcher
}

fn runner() -> QueryRunner<MockFetcher, OwnerRegistry> {
    QueryRunner::with_registry(fetcher(), collections(), OwnerRegistry)
        .with_mutator(RetryMutator::new(fetcher()))
}

/// A mutator that hands every attempt its own batch, as the storage one does,
/// so the batch paths run their closure here.
struct RetryMutator {
    fetcher: Arc<MockFetcher>,
    me: OnceLock<Weak<RetryMutator>>,
    updates: AtomicUsize,
}

impl RetryMutator {
    fn new(fetcher: MockFetcher) -> Arc<Self> {
        let mutator = Arc::new(Self {
            fetcher: Arc::new(fetcher),
            me: OnceLock::new(),
            updates: AtomicUsize::new(0),
        });
        mutator.me.set(Arc::downgrade(&mutator)).unwrap();
        mutator
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocMutator for RetryMutator {
    fn crdts(&self) -> crdt::Crdts {
        crdt::Crdts::default()
    }

    fn engine_retries_batches(&self) -> bool {
        true
    }

    async fn begin_batch(&self) -> crate::Result<Option<MutationBatch>> {
        let me = self
            .me
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| QueryError::execution("the batch mutator is gone"))?;
        let mutator: Arc<dyn DocMutator> = me.clone();
        let controller: Arc<dyn MutationBatchController> = me;
        let fetcher: Arc<dyn DocFetcher> = self.fetcher.clone();
        Ok(Some(MutationBatch::new(mutator, fetcher, controller)))
    }

    async fn create(&self, _collection: &str, mut doc: Document) -> crate::Result<CreateResult> {
        doc.set_id(DocID::new_v0_from_seed("retry-mutator-create"));
        Ok(CreateResult::new(doc.id().unwrap().clone(), doc))
    }

    async fn update(
        &self,
        _collection: &str,
        doc: Document,
        fields: RapidHashSet<String>,
    ) -> crate::Result<UpdateResult> {
        self.updates.fetch_add(1, Ordering::SeqCst);
        Ok(UpdateResult::new(doc, fields.len()))
    }

    async fn delete(&self, _collection: &str, id: &DocID) -> crate::Result<DeleteResult> {
        Ok(DeleteResult::new(id.clone(), true))
    }

    async fn exists(&self, _collection: &str, _id: &DocID) -> crate::Result<bool> {
        Ok(false)
    }

    async fn get_for_update(
        &self,
        _collection: &str,
        _id: &DocID,
    ) -> crate::Result<Option<Document>> {
        Ok(None)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl MutationBatchController for RetryMutator {
    async fn commit(&self) -> crate::Result<()> {
        Ok(())
    }

    async fn discard(&self) -> crate::Result<()> {
        Ok(())
    }
}

/// The capsule an engine-retried batch is given: the retry boundary, with
/// nothing prepared per mutation.
fn retried() -> PreparedMutations {
    PreparedMutations {
        engine_managed_retry: true,
        ..Default::default()
    }
}

/// The runner a batch and an explained batch are given: the executor hands
/// them one that already carries the walk's set, so these tests install it
/// here and check that the batch's own fetcher is guarded by it.
fn installed() -> QueryRunner<MockFetcher, OwnerRegistry> {
    let mut narrowed = DecidedCollections::new();
    narrowed.insert("Phantom");
    runner().with_backstop(Arc::new(narrowed.without("Alpha")))
}

/// A doctor that keeps `Alpha` alone: the set a mutation on `Alpha` installs,
/// with the collection its return selection reaches dropped, so only the
/// return selection's read of `Beta` can be the refusal.
fn alpha_alone() -> Arc<super::BackstopDoctor> {
    Arc::new(|walked| {
        walked.map(|_| {
            let mut kept = DecidedCollections::new();
            kept.insert("Alpha");
            Arc::new(kept)
        })
    })
}

/// The one refusal a response carries: its message, its `invalid_request`
/// flag and its code.
fn refusal(response: &QueryResponse) -> (String, bool, Option<String>) {
    let [error, ..] = response.errors.as_slice() else {
        panic!("expected the backstop's refusal, got {:?}", response.data);
    };
    (
        error.message.clone(),
        error.is_invalid_request(),
        error.code().map(str::to_owned),
    )
}

/// The one refusal an error is, in the class the response would carry.
fn refusal_error(error: QueryError) -> (String, bool, Option<String>) {
    let response = QueryResponseError::from_query_error(error);
    let (message, invalid, code) = (
        response.message.clone(),
        response.is_invalid_request(),
        response.code().map(str::to_owned),
    );
    (message, invalid, code)
}

/// Autocommit: the executor installs the walk's set on the runner every read
/// below goes through.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn autocommit_installs_the_walks_set() {
    workers::block_on(async {
        let response = runner()
            .with_backstop_doctor(drop_alpha())
            .execute(QueryRequest::new("query { Alpha { name } }"))
            .await;
        assert_eq!(refusal(&response), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// The same request without the doctor is answered, so the refusal above is
/// the backstop's.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_undoctored_walk_reads_its_own_collection() {
    workers::block_on(async {
        let response = runner()
            .execute(QueryRequest::new("query { Alpha { name } }"))
            .await;
        assert!(!response.has_errors(), "{response:?}");
    })
    .unwrap();
}

/// A transaction's turn installs the walk's set on the fetcher it lends.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_turn_installs_the_walks_set() {
    workers::block_on(async {
        let registry = MockTxnRegistry::new(fetcher());
        let runner = QueryRunner::with_registry(fetcher(), collections(), registry)
            .with_mutator(RetryMutator::new(fetcher()))
            .with_backstop_doctor(drop_alpha());
        let handle = runner.begin_txn(true).await.unwrap();
        let response = runner
            .execute_in_txn(QueryRequest::new("query { Alpha { name } }"), &handle)
            .await;
        assert_eq!(refusal(&response).0, REFUSAL);
        runner.discard_txn(&handle).await.unwrap();
    })
    .unwrap();
}

/// Preparation installs the walk's set on the fetcher the documents a write
/// targets are chosen through.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn preparation_installs_the_walks_set() {
    workers::block_on(async {
        let request = QueryRequest::new(format!(
            r#"mutation {{ update_Alpha(docID: ["{}"], input: {{name: "Bob"}}) {{ name }} }}"#,
            alpha_id()
        ));
        let error = runner()
            .with_backstop_doctor(drop_alpha())
            .prepare_mutations(&request)
            .await
            .expect_err("the read behind preparation is outside the set");
        assert_eq!(refusal_error(error), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// A mutation batch installs the walk's set on the batch's own fetcher.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_mutation_batch_installs_the_walks_set() {
    workers::block_on(async {
        let runner = installed();
        let mutator: Arc<dyn DocMutator> = Arc::clone(runner.mutator.as_ref().unwrap());
        let mutations = crate::parse_mutations(
            r#"mutation { update_Alpha(filter: {name: {_eq: "Anna"}}, input: {name: "Bob"}) { name } }"#,
        )
        .unwrap();
        let prepared = retried();
        let error = runner
            .execute_parsed_mutations(mutations, mutator, None, None, Some(&prepared))
            .await
            .expect_err("the batch's own selection read is outside the set");
        assert_eq!(refusal_error(error), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// The `@explain(type: execute)` batch installs the walk's set on its own
/// fetcher, as a plain mutation batch does.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_explain_execute_batch_installs_the_walks_set() {
    workers::block_on(async {
        let runner = installed();
        let mutations = crate::parse_mutations(
            r#"mutation { update_Alpha(filter: {name: {_eq: "Anna"}}, input: {name: "Bob"}) { name } }"#,
        )
        .unwrap();
        let prepared = retried();
        let error = runner
            .execute_mutations_explain(&mutations, Some(&prepared), None)
            .await
            .expect_err("the explained batch's own selection read is outside the set");
        assert_eq!(refusal_error(error), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// Each `@export` step installs the set its own walk decided: the
/// request-level walk decides only the statically unconditional roots, so its
/// set would refuse the step's own reads.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn every_export_step_installs_its_own_walks_set() {
    workers::block_on(async {
        let response = runner()
            .with_backstop_doctor(drop_alpha())
            .execute(QueryRequest::new(
                r#"query { Alpha { name @export(as: "n") } Beta(filter: {name: {_eq: $n}}) { name } }"#,
            ))
            .await;
        assert_eq!(refusal(&response).0, REFUSAL);
    })
    .unwrap();
}

/// The backstop's refusal is the walk's: the same message, `invalid_request`
/// and no code, so a client cannot tell them apart and SSE closes on both.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_backstops_refusal_is_the_walks() {
    let backstop = QueryResponseError::from_query_error(QueryError::access_refused(REFUSAL));
    let refused = not_authorized(NodePermission::CollectionGet);
    let [walk] = refused.errors.as_slice() else {
        panic!("expected one error, got {:?}", refused.errors);
    };
    assert_eq!(backstop.message, walk.message);
    assert_eq!(backstop.is_invalid_request(), walk.is_invalid_request());
    assert_eq!(backstop.code(), walk.code());
    assert_eq!(walk.code(), None);
    assert!(backstop.is_access_refused());
    assert!(walk.is_access_refused());
    assert!(backstop
        .message
        .starts_with("not authorized to perform operation"));
}

/// A refusal from the return-selection re-query is the request's: the batch
/// aborts instead of dropping the relation fields and committing the write.
/// The write's own collection is inside the set, so only the re-query's
/// relation read can be the refusal.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_refused_return_selection_fails_the_batch() {
    workers::block_on(async {
        let runner = installed_alpha_only();
        let mutator: Arc<dyn DocMutator> = Arc::clone(runner.mutator.as_ref().unwrap());
        let mutations = crate::parse_mutations(&format!(
            r#"mutation {{ update_Alpha(docID: ["{}"], input: {{name: "Bob"}}) {{ name beta {{ name }} }} }}"#,
            alpha_id()
        ))
        .unwrap();
        let prepared = retried();
        let error = runner
            .execute_parsed_mutations(mutations, mutator, None, None, Some(&prepared))
            .await
            .expect_err("the re-query's refusal is the batch's");
        assert_eq!(refusal_error(error), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// A walk with nothing to enforce installs nothing; the doctor is asked with
/// `None` and answers `None`, so no path can invent a set.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_walk_with_no_set_installs_nothing() {
    let runner = runner().with_backstop_doctor(drop_alpha());
    assert!(runner.installable_backstop(&Default::default()).is_none());
}

/// The direct mutation API installs the walk's set on the runner its reads go
/// through: the executor's own install is not on this path, so without one
/// here the return selection's relation read is answered instead of refused.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_direct_mutation_api_installs_the_walks_set() {
    workers::block_on(async {
        let assignment = format!(
            r#"mutation {{ update_Alpha(docID: ["{}"], input: {{name: "Bob"}}) {{ name beta {{ name }} }} }}"#,
            alpha_id()
        );
        let error = runner()
            .with_backstop_doctor(alpha_alone())
            .execute_mutation_with_identity_and_vars(&assignment, None, None)
            .await
            .expect_err("the return selection's relation read is outside the set");
        assert_eq!(refusal_error(error), (REFUSAL.into(), true, None));
    })
    .unwrap();
}

/// The same request without the doctor is answered, so the refusal above is
/// the backstop's, not one the mutation path adds.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn the_undoctored_direct_mutation_api_answers() {
    workers::block_on(async {
        let assignment = format!(
            r#"mutation {{ update_Alpha(docID: ["{}"], input: {{name: "Bob"}}) {{ name beta {{ name }} }} }}"#,
            alpha_id()
        );
        runner()
            .execute_mutation_with_identity_and_vars(&assignment, None, None)
            .await
            .expect("the walk decided both collections");
    })
    .unwrap();
}
