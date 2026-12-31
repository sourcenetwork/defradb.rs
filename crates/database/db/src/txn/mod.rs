/// Database transaction wrapper matching Go's internal/db/txn.go.
///
/// DbTxn wraps a BasicTxn and adds:
/// - Explicit/implicit transaction handling
/// - Transaction-scoped collection cache (lazy loading)
/// - Reference to the database for collection operations
use crate::collection::{populate_collection_root_id, Collection};
use crate::error::{Error, Result};
use crate::read::lensed::generation_cache::GenerationCache;
use catalog::Catalog;
use cid::Cid;
use datastore::{BasicTxn, NamespaceView, RootView};
use rapidhash::RapidHashMap;
use schema::CollectionVersion;
use std::sync::Arc;

use crate::index::vector::engine::diskann::CodeCaches;
use storage::corekv::{IterOptions, Key, OnAbort, OnCommit};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey, CollectionVersionKey};

mod attempt;
mod catalog;
pub mod commit_gate;
pub mod context;
pub(crate) mod fence;
pub(crate) mod held;
pub(crate) mod lenses;
pub(crate) mod owner;
pub mod registry;
#[cfg(test)]
mod version_scan_tests;
mod view_acp;

pub use view_acp::ViewAcpRegistrationInput;

/// How many version index keys `DbTxn::collection_id_from_indexes` reads
/// before it lets other tasks on the worker run.
const VERSION_SCAN_YIELD_EVERY: u32 = 256;

/// Resolve a registered name through this transaction, including legacy names
/// that contain the definition instead of its version ID.
pub(crate) async fn load_collection_definition(
    systemstore: &NamespaceView,
    name: &str,
) -> Result<Option<CollectionVersion>> {
    let Some(mapping) = systemstore
        .get(&CollectionNameKey::new(name).bytes())
        .await?
    else {
        return Ok(None);
    };
    let definition = match std::str::from_utf8(&mapping) {
        Ok(version_id) if !version_id.starts_with('{') => {
            let Some(data) = systemstore
                .get(&CollectionKey::new(version_id).bytes())
                .await?
            else {
                tracing::warn!(
                    collection_name = %name,
                    version_id = %version_id,
                    "Collection version_id found but definition missing"
                );
                return Ok(None);
            };
            data
        }
        _ => mapping,
    };
    let mut schema = serde_json::from_slice(&definition).map_err(|error| {
        Error::collection_schema_json(
            format!("failed to deserialize schema for collection '{}'", name),
            error,
        )
    })?;
    populate_collection_root_id(systemstore, &mut schema).await?;
    Ok(Some(schema))
}

pub(crate) struct ProjectionInputs(pub query::prepared::PreparedInputMemo);

pub(crate) const VIEW_ACP_CLEANING_PREFIX: &[u8] = b"cleaning:";
pub(crate) const VIEW_ACP_CLEANED_PREFIX: &[u8] = b"cleaned:";
pub(crate) const VIEW_ACP_REGISTERED_PREFIX: &str = "registered:";

pub(crate) type ViewAcpCleanupToken = u128;

pub(crate) fn view_acp_durable_token(id: u64) -> ViewAcpCleanupToken {
    // The high word keeps durable IDs distinct from every legacy u64 token.
    (1u128 << 64) + u128::from(id)
}

#[derive(Clone)]
pub(crate) struct ViewAcpCleanupClaim {
    pub(crate) token: ViewAcpCleanupToken,
    pub(crate) event: Arc<regolith::sync::Event>,
}

pub(crate) fn view_acp_cleanup_value(token: ViewAcpCleanupToken) -> Vec<u8> {
    let mut value = VIEW_ACP_CLEANING_PREFIX.to_vec();
    value.extend_from_slice(token.to_string().as_bytes());
    value
}

pub(crate) fn view_acp_cleaned_value(token: ViewAcpCleanupToken) -> Vec<u8> {
    let mut value = VIEW_ACP_CLEANED_PREFIX.to_vec();
    value.extend_from_slice(token.to_string().as_bytes());
    value
}

pub(crate) fn view_acp_cleanup_token(value: &[u8]) -> Option<ViewAcpCleanupToken> {
    std::str::from_utf8(value.strip_prefix(VIEW_ACP_CLEANING_PREFIX)?)
        .ok()?
        .parse()
        .ok()
}

/// Whether `error` leaves the attempt's commit possibly landed.
pub(crate) fn may_have_committed(error: &Error) -> bool {
    let storage = match error {
        Error::Storage(error) | Error::Datastore(datastore::Error::Storage(error)) => error,
        _ => return false,
    };
    matches!(
        storage.commit_outcome(),
        Some(defra_core::CommitOutcome::Indeterminate)
    )
}

/// Bind the request's context and prepared inputs to `view` for the host's
/// document projector. Without a projector the view is returned as it is: a
/// mutation pays nothing for a projection it does not run.
#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
pub(crate) fn bind_projection(
    view: NamespaceView,
    context: &defra_core::RequestContext,
    inputs: Option<&query::prepared::PreparedInputMemo>,
) -> NamespaceView {
    if !crate::document_projection::has_document_projector(&view) {
        return view;
    }
    view.with_projection_context(context)
        .with_projection_inputs(Arc::new(ProjectionInputs(
            inputs.cloned().unwrap_or_default(),
        )))
}

pub(crate) struct ProjectionAuthority(pub Arc<acp::outbox::PreparedRelationship>);

impl datastore::multistore::ProjectionAuthority for ProjectionAuthority {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl datastore::multistore::ProjectionAcpInputs for ProjectionInputs {
    fn get(&self, bytes: &[u8]) -> Option<Arc<[u8]>> {
        let request = query::prepared::PreparedInputRequest::new(
            query::prepared::PreparedInputKind::ProjectionAcp,
            bytes.to_vec(),
        );
        self.0.get(&request)
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn authority(
        &self,
        bytes: &[u8],
    ) -> Option<Arc<dyn datastore::multistore::ProjectionAuthority>> {
        let request = query::prepared::PreparedInputRequest::new(
            query::prepared::PreparedInputKind::ProjectionAcp,
            bytes.to_vec(),
        );
        self.0.relationship_authority(&request).map(|authority| {
            Arc::new(ProjectionAuthority(authority))
                as Arc<dyn datastore::multistore::ProjectionAuthority>
        })
    }
}

#[derive(Clone)]
pub(crate) struct OwedAcpRegistration {
    acp: Arc<dyn acp::DocumentACP>,
    creator: identity::Did,
    request_bearer_token: Option<String>,
    request_bearer_bound: bool,
    shared_transport_sentinel: Option<defra_core::SharedTransportSentinel>,
    schemas: Vec<CollectionVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct RegisteredAcpObject {
    policy_id: String,
    resource: String,
    object_id: String,
}

impl RegisteredAcpObject {
    pub(crate) fn object_id(&self) -> &str {
        &self.object_id
    }
}

#[derive(Default)]
pub(crate) struct ViewRegistrationEvidence {
    pub(crate) created: Vec<RegisteredAcpObject>,
    pub(crate) unattributed: Vec<RegisteredAcpObject>,
    pub(crate) receipts: Vec<(RegisteredAcpObject, acp::VeraRegistrationReceipt)>,
    pub(crate) handoffs: Vec<acp::ViewRegistrationHandoff>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ViewRegistrationIntent {
    pub(crate) id: acp::AppAttemptId,
    pub(crate) objects: Vec<RegisteredAcpObject>,
    pub(crate) handoff: Option<acp::ViewRegistrationHandoff>,
    #[serde(default)]
    pub(crate) dispatch: Option<ViewRegistrationPhase>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum ViewRegistrationPhase {
    Planned(acp::ViewJournalId),
    Released(acp::ViewJournalId),
}

#[derive(Clone, Copy)]
pub(crate) enum ViewRegistrationCheckpointKey {
    ActionBatch(u64),
    Standalone(u64),
}

pub(crate) struct ViewRegistrationDispatch {
    pub(crate) db: Arc<crate::database::DB>,
    pub(crate) key: ViewRegistrationCheckpointKey,
}

pub(crate) trait ViewRegistrationCheckpoint<Future>:
    FnOnce(
    Vec<RegisteredAcpObject>,
    Vec<acp::ViewRegistrationAttempt>,
    Option<acp::ViewJournalId>,
) -> Future
{
}

impl<Checkpoint, Future> ViewRegistrationCheckpoint<Future> for Checkpoint where
    Checkpoint: FnOnce(
        Vec<RegisteredAcpObject>,
        Vec<acp::ViewRegistrationAttempt>,
        Option<acp::ViewJournalId>,
    ) -> Future
{
}

/// A registration that failed, with its evidence kept for cleanup.
pub(crate) struct PartialRegistration {
    pub(crate) error: Error,
    pub(crate) evidence: ViewRegistrationEvidence,
}

impl OwedAcpRegistration {
    /// The collections whose ACP objects it registers.
    pub(crate) fn object_ids(&self) -> Vec<String> {
        self.schemas
            .iter()
            .filter(|schema| schema.is_branchable && schema.policy.is_some())
            .map(|schema| schema.collection_id.clone())
            .collect()
    }

    fn new(
        context: &defra_core::RequestContext,
        acp: Arc<dyn acp::DocumentACP>,
        creator: identity::Did,
        schemas: Vec<CollectionVersion>,
    ) -> Self {
        let request_bearer_token = context.bearer_token_for(creator.as_str());
        Self {
            acp,
            creator,
            request_bearer_token,
            request_bearer_bound: context.bearer_names_request(),
            shared_transport_sentinel: context.shared_transport_sentinel().cloned(),
            schemas,
        }
    }

    fn has_work(&self) -> bool {
        self.shared_transport_sentinel.is_some()
            || self
                .schemas
                .iter()
                .any(|schema| schema.is_branchable && schema.policy.is_some())
    }

    fn matches_schemas(&self, schemas: &[CollectionVersion]) -> bool {
        view_acp::same_registration_schemas(&self.schemas, schemas)
    }

    pub(crate) async fn run(self) -> Result<()> {
        self.run_registration(None, |_, _, _| std::future::ready(Ok(())))
            .await
            .map(|_| ())
            .map_err(|partial| partial.error)
    }

    /// [`Self::run`], preserving the provider's attribution on either outcome.
    pub(crate) async fn run_keeping_prefix<Checkpoint, Future>(
        self,
        dispatch: &dyn acp::ViewRegistrationDispatch,
        checkpoint: Checkpoint,
    ) -> std::result::Result<ViewRegistrationEvidence, Box<PartialRegistration>>
    where
        Checkpoint: ViewRegistrationCheckpoint<Future>,
        Future: std::future::Future<Output = Result<()>>,
    {
        self.run_registration(Some(dispatch), checkpoint).await
    }

    async fn run_registration<Checkpoint, Future>(
        self,
        dispatch: Option<&dyn acp::ViewRegistrationDispatch>,
        checkpoint: Checkpoint,
    ) -> std::result::Result<ViewRegistrationEvidence, Box<PartialRegistration>>
    where
        Checkpoint: ViewRegistrationCheckpoint<Future>,
        Future: std::future::Future<Output = Result<()>>,
    {
        let OwedAcpRegistration {
            acp,
            creator,
            request_bearer_token,
            request_bearer_bound,
            shared_transport_sentinel: restoration,
            schemas,
        } = self;
        let request = view_acp_request_context(
            Some(creator.to_string()),
            request_bearer_token,
            request_bearer_bound,
        );
        let acp = acp::bound_to_request(&acp, &request);
        request
            .mirror(async move {
                // Each collection is decided first, then those still owed are
                // registered together: an external provider applies them as
                // one list. One that two schemas name is registered once.
                let mut owed: Vec<acp::AcpObject<'_>> = Vec::new();
                let mut registered = Vec::new();
                for schema in &schemas {
                    if let Some(query) = &restoration {
                        let matching = schemas.len() == 1
                            && schema.is_branchable
                            && schema.collection_id == query.child
                            && creator.as_str() == query.device
                            && schema.policy.as_ref().is_some_and(|policy| {
                                policy.id == query.policy && policy.resource_name == query.resource
                            });
                        let verified =
                            acp.verify_transport_sentinel(query)
                                .await
                                .map_err(|error| {
                                    (Error::from(error), ViewRegistrationEvidence::default())
                                })?;
                        if !matching || !verified {
                            return Err((
                                Error::from(acp::Error::PermissionDenied(
                                    "shared transport sentinel evidence does not match".into(),
                                )),
                                ViewRegistrationEvidence::default(),
                            ));
                        }
                        continue;
                    }
                    if let Some(object) = crate::collection::acp::collection_to_register_acp(
                        acp.as_ref(),
                        Some(&creator),
                        schema,
                    )
                    .await
                    .map_err(|error| (Error::from(error), ViewRegistrationEvidence::default()))?
                    {
                        if !owed.contains(&object) {
                            owed.push(object);
                            registered.push(RegisteredAcpObject {
                                policy_id: object.policy_id.to_owned(),
                                resource: object.resource.to_owned(),
                                object_id: object.object_id.to_owned(),
                            });
                        }
                    }
                }
                if owed.is_empty() {
                    Ok(ViewRegistrationEvidence::default())
                } else if let Some(dispatch) = dispatch {
                    let journal = acp.view_journal_id();
                    let mut attempts = Vec::new();
                    if let Some(limit) = acp.view_registration_batch_limit() {
                        if journal.is_none() {
                            return Err((
                                Error::DocumentAcp(acp::Error::ViewRegistrationDispatchClosed),
                                ViewRegistrationEvidence::default(),
                            ));
                        }
                        for start in (0..owed.len()).step_by(limit.get()) {
                            let len = (owed.len() - start).min(limit.get());
                            if len > 1 {
                                attempts.push(registration_attempt(start, len));
                            }
                            attempts.extend(
                                (start..start + len).map(|index| registration_attempt(index, 1)),
                            );
                        }
                    }
                    checkpoint(registered.clone(), attempts.clone(), journal)
                        .await
                        .map_err(|error| (error, ViewRegistrationEvidence::default()))?;
                    let (answer, handoffs) = acp
                        .register_bound_view_objects(&creator, &owed, &attempts, dispatch)
                        .await;
                    let resolve = |indices: Vec<usize>| {
                        indices
                            .into_iter()
                            .filter_map(|index| registered.get(index).cloned())
                            .collect()
                    };
                    let evidence = ViewRegistrationEvidence {
                        created: resolve(answer.created),
                        unattributed: resolve(answer.unattributed),
                        receipts: answer
                            .receipts
                            .into_iter()
                            .filter_map(|(index, receipt)| {
                                Some((registered.get(index)?.clone(), receipt))
                            })
                            .collect(),
                        handoffs,
                    };
                    match answer.result {
                        Ok(()) => Ok(evidence),
                        Err(error) => {
                            let error = match error {
                                acp::Error::Registration(failure) => failure.error,
                                error => error,
                            };
                            let error = match error {
                                acp::Error::ViewRegistrationDispatchClosed
                                | acp::Error::ViewRegistrationDispatchStorage(_) => {
                                    Error::DocumentAcp(error)
                                }
                                error => Error::from(error),
                            };
                            Err((error, evidence))
                        }
                    }
                } else {
                    acp.register_objects(&creator, &owed)
                        .await
                        .map(|()| ViewRegistrationEvidence::default())
                        .map_err(|error| (Error::from(error), ViewRegistrationEvidence::default()))
                }
            })
            .await
            .map_err(|(error, evidence)| Box::new(PartialRegistration { error, evidence }))
    }

    pub(crate) async fn unregister(
        context: &defra_core::RequestContext,
        acp: Arc<dyn acp::DocumentACP>,
        creator: identity::Did,
        objects: Vec<RegisteredAcpObject>,
    ) -> Result<()> {
        if objects.is_empty() {
            return Ok(());
        }
        let request_bearer_token = context.bearer_token_for(creator.as_str());
        let request = view_acp_request_context(
            Some(creator.to_string()),
            request_bearer_token,
            context.bearer_names_request(),
        );
        let acp = acp::bound_to_request(&acp, &request);
        request
            .mirror(async move {
                let mut first_error = None;
                for object in objects {
                    if let Err(error) = acp
                        .undo_attributed_view_registration(
                            &creator,
                            acp::AcpObject::new(
                                &object.policy_id,
                                &object.resource,
                                &object.object_id,
                            ),
                        )
                        .await
                    {
                        first_error.get_or_insert(error);
                    }
                }
                match first_error {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            })
            .await
            .map_err(Error::from)
    }
}

fn view_acp_request_context(
    did: Option<String>,
    token: Option<String>,
    request_bound: bool,
) -> defra_core::RequestContext {
    let context = defra_core::RequestContext::ambient();
    match (request_bound, did, token) {
        (true, Some(did), Some(token)) => context.with_request_delegation(did, token),
        (_, did, token) => context.with_bearer(did, token),
    }
}

fn registration_attempt(start: usize, len: usize) -> acp::ViewRegistrationAttempt {
    acp::ViewRegistrationAttempt {
        id: acp::AppAttemptId::from_bytes(rand::random()),
        start,
        len,
    }
}

/// Database transaction wrapper.
///
/// This wraps a BasicTxn and provides:
/// - Explicit/implicit transaction handling
/// - Transaction-scoped collection cache with lazy loading
/// - Access to the underlying store for collection operations
///
/// Explicit transactions are created by the user and must be explicitly
/// committed or discarded. When a method receives an explicit transaction,
/// it should NOT commit or discard it.
///
/// Implicit transactions are created internally by database methods.
/// They are automatically committed on success and discarded on error.
///
/// Transaction liveness is tracked by the `txn` field:
/// - `Some(txn)` = transaction is active
/// - `None` = transaction has been committed or discarded
///
/// The collection cache is populated lazily from the SystemStore on first
/// access, matching the Go DefraDB pattern for transaction isolation.
///
/// Everything a request does with the transaction takes `&self`, so the
/// handles of one request (its fetcher, mutator and collection provider)
/// share it with no lock. What needs it held alone (a statement savepoint, the
/// commit, a discard) takes `&mut self` or `self`.
pub struct DbTxn {
    /// The underlying BasicTxn. `None` after commit/discard.
    txn: Option<BasicTxn>,
    /// Whether this is an explicit transaction.
    explicit: bool,
    /// The ID of the handle an explicit transaction is known to its callers
    /// by, once its registry named it.
    handle_id: Option<u64>,
    /// The collections this transaction loaded, changed and created, and the
    /// branchable collection ACP registrations that must succeed before the
    /// storage commit, otherwise a protected collection could be persisted
    /// without its collection-level ACP object.
    catalog: Catalog,
    schema_heads: regolith::sync::Atom<RapidHashMap<String, (Vec<Cid>, u64)>>,
    /// The database's resident DiskANN codes, for searches in this transaction.
    vector_codes: Arc<CodeCaches>,
    /// The database's committed collections, so a collection this transaction
    /// loads with the same definition reuses the cached handle's decoded state.
    shared_collections: Option<Arc<crate::collection::epoch::EpochedCollections>>,
    /// Where a commit that owes a deferred index asks for its drain.
    owed_requests: Option<crate::owed::Requests>,
    statement_savepoint: Option<StatementSavepoint>,
    /// How many relationship changes owed to an external ACP provider this
    /// transaction has staged (see [`acp::outbox`]). Made when the first one
    /// is staged: a transaction that stages none carries nothing for it.
    owed_staged: regolith::sync::OnceCell<acp::StagedCount>,
    /// The owners a document ACP that cannot join this transaction told it,
    /// for its commit to confirm (see [`query::txn::ObservedOwners`]). Made
    /// when the first one is kept.
    observed_owners: regolith::sync::OnceCell<Arc<query::txn::ObservedOwners>>,
    /// The registrations this transaction's creates owe an external document
    /// ACP, settled together by the first of their commit hooks to run. Made
    /// when the first one is owed.
    commit_registrations: regolith::sync::OnceCell<Arc<acp::CommitRegistrations>>,
    /// The CRDT types of the node whose store the transaction runs on, kept
    /// past the commit for the collections it hands out.
    crdts: crdt::Crdts,
    /// The store this transaction runs on, for reading Blob pieces and for a
    /// later snapshot of it. `None` for a transaction begun without one.
    store: Option<Arc<storage::DynStore>>,
    /// The fence of this transaction's explicit commit, once its owner hands
    /// it over. Post-commit work uses it to wait for every other landing
    /// commit without waiting on its own.
    commit_token: Arc<regolith::sync::Atom<Option<fence::CommitToken>>>,
}

/// What a statement's rollback puts back beside the engine's own savepoint.
struct StatementSavepoint {
    catalog: catalog::Snapshot,
    schema_heads: RapidHashMap<String, (Vec<Cid>, u64)>,
    /// The owed changes staged before the statement.
    owed_staged: u32,
}

/// A transaction lent to the handles of one request (its fetcher, mutator and
/// collection provider). They share it through `&self`, with no lock;
/// whoever lent it takes it back with [`reclaim`] once they are gone.
pub type LentTxn = Arc<DbTxn>;

/// Takes a lent transaction back, by value. A handle that still holds it (an
/// open stream, a component kept past its request) is an error, never a wait.
pub fn reclaim(txn: LentTxn) -> Result<DbTxn> {
    Arc::try_unwrap(txn).map_err(|_| Error::TxnInUse)
}

/// A transaction is lent to the handles of one request as a shared value, so
/// it must be shareable: checked here at compile time.
#[cfg(not(target_arch = "wasm32"))]
fn _lendable() {
    fn shareable<T>()
    where
        T: Send + Sync,
    {
    }
    shareable::<DbTxn>();
}

impl DbTxn {
    /// Create a new implicit DbTxn.
    pub fn new(txn: BasicTxn) -> Self {
        Self::with_codes(txn, false, Arc::default())
    }

    /// An implicit transaction of a database, sharing its vector code caches.
    /// Built with them rather than given them after: caches of its own would
    /// allocate a lock-free map only to drop it, on every transaction.
    pub(crate) fn of_database(txn: BasicTxn, codes: Arc<CodeCaches>) -> Self {
        Self::with_codes(txn, false, codes)
    }

    fn with_codes(txn: BasicTxn, explicit: bool, vector_codes: Arc<CodeCaches>) -> Self {
        Self {
            crdts: txn.crdts().clone(),
            txn: Some(txn),
            explicit,
            handle_id: None,
            catalog: Catalog::new(),
            schema_heads: regolith::sync::Atom::new(RapidHashMap::default()),
            vector_codes,
            shared_collections: None,
            owed_requests: None,
            statement_savepoint: None,
            owed_staged: regolith::sync::OnceCell::new(),
            observed_owners: regolith::sync::OnceCell::new(),
            commit_registrations: regolith::sync::OnceCell::new(),
            store: None,
            commit_token: Arc::new(regolith::sync::Atom::new(None)),
        }
    }

    pub(crate) fn commit_token(&self) -> Arc<regolith::sync::Atom<Option<fence::CommitToken>>> {
        Arc::clone(&self.commit_token)
    }

    fn set_commit_token(&self, token: fence::CommitToken) {
        self.commit_token.store(Some(token));
    }

    pub(crate) fn on_store(mut self, store: Arc<storage::DynStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// A read-only transaction on the same store, begun now: it sees every
    /// commit that has landed. `None` when this transaction does not know
    /// its store.
    pub(crate) async fn later(&self) -> Result<Option<Self>> {
        let Some(store) = self.store.as_ref() else {
            return Ok(None);
        };
        let id = self.txn.as_ref().map_or(0, BasicTxn::id);
        let txn = BasicTxn::new(&**store, id, true)
            .await
            .map_err(Error::from)?;
        Ok(Some(
            Self::of_database(txn, self.vector_codes.clone()).on_store(Arc::clone(store)),
        ))
    }

    /// The bytes of a Blob value one document holds, through this transaction.
    pub(crate) async fn blob_bytes(
        &self,
        request: &query::fetcher::BlobRequest,
    ) -> query::error::Result<query::fetcher::BlobHeld<Vec<u8>>> {
        let Some(store) = self.store.as_ref() else {
            return Err(query::error::QueryError::execution(
                "this transaction cannot read Blob pieces",
            ));
        };
        let pieces = storage::stores::piece_store::PieceStore::from_dyn(
            (**store).clone(),
            storage::corekv::RetryOptions::new(1),
        )?;
        let systemstore = self
            .systemstore()
            .map_err(|error| crate::error::storage_query_error(error, "read blob"))?;
        crate::read::blob::owned_bytes(&systemstore, &pieces, request).await
    }

    /// Whether `doc_id` has every piece of `source` here, by its own records.
    pub(crate) async fn blob_local(
        &self,
        doc_id: &str,
        source: &query::fetcher::BlobSource,
    ) -> query::error::Result<bool> {
        let Some(store) = self.store.as_ref() else {
            return Err(query::error::QueryError::execution(
                "this transaction cannot read Blob pieces",
            ));
        };
        let pieces = storage::stores::piece_store::PieceStore::from_dyn(
            (**store).clone(),
            storage::corekv::RetryOptions::new(1),
        )?;
        let systemstore = self
            .systemstore()
            .map_err(|error| crate::error::storage_query_error(error, "read blob"))?;
        crate::read::blob::holds_all(&systemstore, &pieces, source.root(), doc_id).await
    }

    /// The CRDT types of the node whose store the transaction runs on.
    pub fn crdts(&self) -> &crdt::Crdts {
        &self.crdts
    }

    pub(crate) fn vector_codes(&self) -> &Arc<CodeCaches> {
        &self.vector_codes
    }

    pub(crate) fn with_owed_requests(mut self, drains: crate::owed::Requests) -> Self {
        self.owed_requests = Some(drains);
        self
    }

    pub(crate) fn owed_requests(&self) -> Option<&crate::owed::Requests> {
        self.owed_requests.as_ref()
    }

    pub(crate) fn with_shared_collections(
        mut self,
        collections: Arc<crate::collection::epoch::EpochedCollections>,
    ) -> Self {
        self.shared_collections = Some(collections);
        self
    }

    /// The database's committed handle for `name`, if it has one.
    pub(crate) fn shared_collection(&self, name: &str) -> Option<Collection> {
        self.shared_collections
            .as_ref()?
            .peek(|map| map.get(name).cloned())
    }

    /// The collections kept for the committed schema version this
    /// transaction's snapshot sees, and that version. `None` for a transaction
    /// that writes: its commit validates its loads, and it may have staged a
    /// definition of its own.
    pub(crate) async fn committed_collections(
        &self,
    ) -> Result<Option<(u64, &GenerationCache<Collection>)>> {
        let Some(collections) = self.shared_collections.as_ref() else {
            return Ok(None);
        };
        if !self.is_readonly()? {
            return Ok(None);
        }
        Ok(self
            .schema_version()
            .await?
            .map(|version| (version, &collections.committed)))
    }

    /// The database's committed handle for the collection `collection_id`, if
    /// it has one.
    pub(crate) fn shared_collection_by_id(&self, collection_id: &str) -> Option<Collection> {
        self.shared_collections
            .as_ref()?
            .peek(|map| map.by_id(collection_id).cloned())
    }

    /// The database's cached current handle for `version_id`, if it has one.
    pub(crate) fn shared_collection_by_version_id(&self, version_id: &str) -> Option<Collection> {
        self.shared_collections
            .as_ref()?
            .peek(|map| map.by_version(version_id).cloned())
    }

    /// Create a new explicit DbTxn.
    pub fn new_explicit(txn: BasicTxn) -> Self {
        Self::with_codes(txn, true, Arc::default())
    }

    /// Consume this DB transaction into the engine's scoped retry attempt.
    /// Namespace views must already be dropped; the returned callback bundle
    /// is held by storage until the winning commit receipt is available.
    pub fn into_retry_attempt(
        mut self,
    ) -> crate::Result<(
        Box<dyn storage::corekv::RetryAttemptIO>,
        storage::corekv::TxnCallbacks,
    )> {
        if self.catalog.owes() {
            return Err(storage::corekv::Error::Other(
                "retry attempts cannot carry pending collection ACP registrations".into(),
            )
            .into());
        }
        let txn = self
            .txn
            .take()
            .ok_or(storage::corekv::Error::DiscardedTxn)?;
        let (io, callbacks) = txn.into_retry_attempt()?;

        Ok((io, callbacks))
    }

    /// Mark this transaction as explicit.
    ///
    /// Explicit transactions are not automatically committed/discarded
    /// when passed to database methods.
    pub fn make_explicit(&mut self) {
        self.explicit = true;
    }

    /// Name the handle this explicit transaction is known to its callers by.
    pub(crate) fn name_handle(&mut self, id: u64) {
        self.handle_id = Some(id);
    }

    /// The ID of the handle this transaction is known to its callers by;
    /// `None` for a transaction that commits on its own.
    pub fn handle_id(&self) -> Option<u64> {
        self.handle_id
    }

    pub(crate) fn schema_head(&self, collection_id: &str) -> Option<(Vec<Cid>, u64)> {
        self.schema_heads
            .peek(|heads| heads.get(collection_id).cloned())
    }

    pub(crate) fn stage_schema_head(&self, collection_id: &str, cid: Cid, priority: u64) {
        self.schema_heads.rcu(|heads| {
            let mut next = heads.clone();
            next.insert(collection_id.to_owned(), (vec![cid], priority));
            next
        });
    }

    pub(crate) fn clear_schema_head(&self, collection_id: &str) {
        self.schema_heads.rcu(|heads| {
            let mut next = heads.clone();
            next.remove(collection_id);
            next
        });
    }

    pub(crate) fn set_statement_savepoint(&mut self) -> Result<()> {
        if !self.explicit || self.statement_savepoint.is_some() {
            return Err(Error::Other(
                "statement savepoint requires an explicit transaction with no active statement"
                    .into(),
            ));
        }
        self.txn
            .as_mut()
            .ok_or(Error::TxnNotActive)?
            .set_savepoint()?;
        self.statement_savepoint = Some(StatementSavepoint {
            catalog: self.catalog.snapshot(),
            schema_heads: self.schema_heads.peek(|heads| heads.clone()),
            owed_staged: self.owed_staged.get().map_or(0, acp::StagedCount::get),
        });
        Ok(())
    }

    pub(crate) fn rollback_statement_savepoint(&mut self) -> Result<()> {
        let Some(savepoint) = self.statement_savepoint.take() else {
            return Err(Error::Other("no statement savepoint is active".into()));
        };
        if let Err(error) = self
            .txn
            .as_mut()
            .ok_or(Error::TxnNotActive)
            .and_then(|txn| txn.rollback_to_savepoint().map_err(Error::from))
        {
            self.statement_savepoint = Some(savepoint);
            return Err(error);
        }
        self.catalog.restore(savepoint.catalog);
        self.schema_heads.store(savepoint.schema_heads);
        if let Some(staged) = self.owed_staged.get() {
            staged.restore(savepoint.owed_staged);
        }
        Ok(())
    }

    pub(crate) fn release_statement_savepoint(&mut self) -> Result<()> {
        if self.statement_savepoint.is_none() {
            return Err(Error::Other("no statement savepoint is active".into()));
        }
        self.txn
            .as_mut()
            .ok_or(Error::TxnNotActive)?
            .release_savepoint()?;
        self.statement_savepoint = None;
        Ok(())
    }

    /// Check if this is an explicit transaction.
    pub fn is_explicit(&self) -> bool {
        self.explicit
    }

    /// Get the transaction ID.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn id(&self) -> Result<u64> {
        self.txn.as_ref().map(|t| t.id()).ok_or(Error::TxnNotActive)
    }

    /// What this transaction's view of the collections depends on, besides
    /// the committed collections: which transaction it is, the changes its
    /// catalog took, and the writes it made to the keys collections are read
    /// from. While all three are unchanged, so is every collection the
    /// transaction reads. `None` once it has been committed or discarded.
    pub fn view_stamp(&self) -> Option<[u64; 3]> {
        let writes = self.txn.as_ref()?.catalog_writes();
        let (serial, generation) = self.catalog.stamp();
        Some([serial, generation, writes])
    }

    /// Whether this transaction has written definitions of its own, which a
    /// handle reused from the cache does not show.
    pub(crate) fn has_staged_definitions(&self) -> bool {
        self.catalog_writes_for_view()
            .is_some_and(|writes| writes > 0)
    }

    /// How many writes this transaction has made to the keys a collection
    /// view is read from, while it is still active.
    pub fn catalog_writes_for_view(&self) -> Option<u64> {
        self.txn.as_ref().map(|txn| txn.catalog_writes())
    }

    /// The committed schema version this transaction's snapshot sees, or
    /// `None` when its own catalog writes mean no committed version describes
    /// the view it answers.
    ///
    /// A read-only transaction, and a writable one that has changed no schema,
    /// sees exactly the committed definitions of its snapshot, so every
    /// collection it resolves is a function of this one value. A transaction
    /// that changed schema answers its own view instead.
    pub async fn schema_version(&self) -> Result<Option<u64>> {
        let txn = self.txn.as_ref().ok_or(Error::TxnNotActive)?;
        txn.schema_version().await.map_err(Error::Datastore)
    }

    /// Check if this is a read-only transaction.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn is_readonly(&self) -> Result<bool> {
        self.txn
            .as_ref()
            .map(|t| t.is_readonly())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the blockstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn blockstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.blockstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the datastore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn datastore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| {
                let view = t.datastore();
                if crate::document_projection::has_document_projector(&view) {
                    view.with_projection_staged(self.owed_staged().shared())
                } else {
                    view
                }
            })
            .ok_or(Error::TxnNotActive)
    }

    /// Get the encstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn encstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.encstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the headstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn headstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.headstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the peerstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn peerstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.peerstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the systemstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn systemstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.systemstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Get the access-control policy store.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn acpstore(&self) -> Result<NamespaceView> {
        self.txn
            .as_ref()
            .map(|t| t.acpstore())
            .ok_or(Error::TxnNotActive)
    }

    /// The registrations this transaction's creates owe an external ACP
    /// provider and the denials of the relationship deletes it has staged,
    /// read through its own writes. A transaction no longer active shows
    /// none.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn acp_registration_projection(&self) -> Arc<query::txn::AcpRegistrationProjection> {
        Arc::new(match self.acpstore() {
            Ok(view) => {
                query::txn::AcpRegistrationProjection::new(acp::PendingRegistrations::new(&view))
                    .with_owed_denials(acp::OwedDenials::new(&view))
            }
            Err(_) => query::txn::AcpRegistrationProjection::detached(),
        })
    }

    /// This transaction's count of the relationship changes it has staged
    /// for an external ACP provider, for every handle that stages through
    /// it. A statement rolled back to its savepoint puts the count back.
    pub fn owed_staged(&self) -> acp::StagedCount {
        self.owed_staged
            .get_or_init_racy(acp::StagedCount::new)
            .clone()
    }

    /// The requests behind the owners a provider told this transaction, each
    /// once; none when it was told nothing, without making the record.
    pub fn observed_owner_requests(&self) -> Vec<query::prepared::PreparedInputRequest> {
        self.observed_owners
            .get()
            .map(|observed| observed.requests())
            .unwrap_or_default()
    }

    /// The owners a provider that cannot join this transaction told it, kept
    /// for its commit to confirm.
    pub fn observed_owners(&self) -> Arc<query::txn::ObservedOwners> {
        self.observed_owners
            .get_or_init_racy(|| Arc::new(query::txn::ObservedOwners::default()))
            .clone()
    }

    /// Get the rootstore.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn rootstore(&self) -> Result<RootView> {
        self.txn
            .as_ref()
            .map(|t| t.rootstore())
            .ok_or(Error::TxnNotActive)
    }

    /// Owe `registration` at this transaction's commit: its hook settles it
    /// with every other registration this transaction owes by then
    /// ([`acp::CommitRegistrations`]). A statement rolled back to its
    /// savepoint drops its hooks as it drops its records.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn owe_acp_registration(&self, registration: acp::CommitRegistration) -> Result<()> {
        let owed = self
            .commit_registrations
            .get_or_init_racy(|| Arc::new(acp::CommitRegistrations::default()));
        self.on_commit(OnCommit::OrderedAsync(owed.owe(registration)))
    }

    /// Register `callback` to run once if the transaction commits. A
    /// read-only transaction refuses ordered work.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn on_commit(&self, callback: OnCommit) -> Result<()> {
        self.txn
            .as_ref()
            .ok_or(Error::TxnNotActive)?
            .on_commit_shared(callback)?;
        Ok(())
    }

    /// Register `callback` to run once if the transaction ends without
    /// committing.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn on_abort(&self, callback: OnAbort) -> Result<()> {
        self.txn
            .as_ref()
            .ok_or(Error::TxnNotActive)?
            .on_abort_shared(callback);
        Ok(())
    }

    /// Register `callback` to run once just before the commit is attempted.
    /// An error from it fails the commit, and the abort callbacks run.
    ///
    /// Returns an error if the transaction has been committed or discarded.
    pub fn before_commit(&self, callback: storage::corekv::BeforeCommit) -> Result<()> {
        self.txn
            .as_ref()
            .ok_or(Error::TxnNotActive)?
            .before_commit_shared(callback);
        Ok(())
    }

    // =========================================================================
    // Collection Cache Methods (Transaction-scoped caching)
    // =========================================================================

    /// Get a collection by name, loading from SystemStore if not in cache.
    ///
    /// This implements lazy loading - collections are loaded on first access.
    /// Returns `None` if the collection doesn't exist in the store.
    ///
    /// The collection is returned by value: the handles a transaction is lent
    /// to share its cache, so nothing borrows into it.
    ///
    /// Storage layout:
    /// - `/collection/name/{name}` - Maps name to version_id (string)
    /// - `/collection/id/{version_id}` - Full collection JSON
    pub async fn get_collection(&self, name: &str) -> Result<Option<Collection>> {
        if let Some(collection) = self.catalog.get(name) {
            return Ok(Some(collection));
        }

        let Some(schema) = load_collection_definition(&self.systemstore()?, name).await? else {
            return Ok(None);
        };
        let collection = Collection::new(schema, self.crdts.clone());
        self.catalog.add_named(name, collection.clone());
        Ok(Some(collection))
    }

    /// The collection ID of the collection named `name`, read from the name
    /// index (`/collection/name/{name}` -> version ID) and the version index
    /// (`/collection/version/{collection_id}/{version_id}`) alone, never from
    /// the stored definition: how a collection whose definition cannot be
    /// decoded is still named. `None` when no collection has the name, the
    /// name still holds a legacy inline definition, or the version index does
    /// not name exactly one collection for its version. A migration's
    /// placeholder can leave its own entry for the same version, under
    /// `ORPHAN_COLLECTION_ID` (skipped) or under another collection's ID (two
    /// collections claim the version, so neither is chosen). An entry for the
    /// version whose collection ID is empty or not UTF-8 is a claimant that
    /// cannot be told apart, so it too leaves the version named by none.
    pub(crate) async fn collection_id_from_indexes(&self, name: &str) -> Result<Option<String>> {
        let systemstore = self.systemstore()?;
        let Some(version_id) = systemstore
            .get(&CollectionNameKey::new(name).bytes())
            .await
            .map_err(Error::from)?
        else {
            return Ok(None);
        };
        let version_id = match std::str::from_utf8(&version_id) {
            Ok(version_id) if !version_id.is_empty() && !version_id.starts_with('{') => version_id,
            _ => return Ok(None),
        };
        let prefix = CollectionVersionKey::version_prefix();
        let opts = IterOptions::new()
            .with_prefix(prefix.clone())
            .with_keys_only(true);
        let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;
        let mut claimants: Vec<String> = Vec::new();
        let mut damaged = false;
        // Any caller, an anonymous one included, can reach this scan before it
        // is authorized, and it reads every collection's versions, so it lets
        // the other tasks on the worker run after each slice of keys.
        let mut budget = workers::Budget::new(VERSION_SCAN_YIELD_EVERY);
        let scanned = loop {
            match iter.next().await {
                Ok(Some(kv)) => {
                    budget.spend(1).await;
                    // The version is compared as bytes, before the collection
                    // ID is decoded, so a damaged claimant of this version is
                    // seen rather than skipped.
                    let Some(rest) = kv.key.strip_prefix(prefix.as_slice()) else {
                        continue;
                    };
                    let Some(split) = rest.iter().rposition(|byte| *byte == b'/') else {
                        continue;
                    };
                    if &rest[split + 1..] != version_id.as_bytes() {
                        continue;
                    }
                    match std::str::from_utf8(&rest[..split]) {
                        Ok(schema::ORPHAN_COLLECTION_ID) => {}
                        Ok(collection_id) if !collection_id.is_empty() => {
                            if !claimants.iter().any(|claimant| claimant == collection_id) {
                                claimants.push(collection_id.to_owned());
                            }
                        }
                        _ => damaged = true,
                    }
                }
                Ok(None) => break Ok(()),
                Err(error) => break Err(Error::Storage(error)),
            }
        };
        let closed = iter.close().await;
        scanned?;
        closed.map_err(Error::Storage)?;
        if damaged || claimants.len() > 1 {
            tracing::warn!(
                collection_name = %name,
                version_id = %version_id,
                claimants = ?claimants,
                damaged,
                "the version index names no single collection for the version; naming none"
            );
            return Ok(None);
        }
        Ok(claimants.pop())
    }

    /// Load all collections from SystemStore into the cache.
    ///
    /// This is called when listing collections or when we need to iterate
    /// over all collections. After calling this, `is_fully_populated()` returns true.
    ///
    /// Storage layout:
    /// - `/collection/name/{name}` - Maps name to version_id (string)
    /// - `/collection/id/{version_id}` - Full collection JSON
    pub async fn load_all_collections(&self) -> Result<()> {
        if self.catalog.is_fully_populated() {
            return Ok(());
        }

        let prefix = CollectionNameKey::name_prefix();
        let mut collections = Vec::new();

        let systemstore = self.systemstore()?;
        let opts = IterOptions::new().with_prefix(prefix.clone());

        let mut iter = systemstore.iterator(opts).await.map_err(|e| {
            tracing::error!(error = ?e, "Failed to create iterator during collection load");
            Error::from(e)
        })?;

        // Collect version_ids first (to avoid holding iterator across lookups)
        let mut name_version_pairs: Vec<(String, String)> = Vec::new();

        while let Some(pair) = iter.next().await.map_err(|e| {
            tracing::error!(error = ?e, "Failed to iterate collections during load");
            Error::Storage(e)
        })? {
            // Validate UTF-8 in key
            let key_str = String::from_utf8(pair.key.to_vec()).map_err(|e| {
                tracing::error!(
                    error = ?e,
                    key_bytes = ?&pair.key[..pair.key.len().min(50)],
                    "Collection key contains invalid UTF-8"
                );
                Error::text_decode("collection key contains invalid UTF-8", e)
            })?;

            let prefix_str = String::from_utf8(prefix.clone()).map_err(|e| {
                Error::Other(format!("internal error: prefix is not valid UTF-8: {}", e))
            })?;

            let name = key_str
                .strip_prefix(&prefix_str)
                .ok_or_else(|| {
                    Error::Other(format!(
                        "collection key '{}' does not match expected prefix '{}'",
                        key_str, prefix_str
                    ))
                })?
                .to_string();

            // Check if value is a version_id string or full JSON (backward compat)
            if let Ok(s) = std::str::from_utf8(&pair.value) {
                if !s.starts_with('{') {
                    // New format: value is version_id
                    name_version_pairs.push((name, s.to_string()));
                    continue;
                }
            }

            // Old format: value is full JSON
            let schema: CollectionVersion = serde_json::from_slice(&pair.value).map_err(|e| {
                tracing::error!(
                    error = ?e,
                    collection_name = %name,
                    "Failed to deserialize schema for collection '{}': {}",
                    name,
                    e
                );
                Error::collection_schema_json(
                    format!("failed to deserialize schema for collection '{}'", name),
                    e,
                )
            })?;
            let mut schema = schema;
            populate_collection_root_id(&systemstore, &mut schema).await?;

            collections.push((name, Collection::new(schema, self.crdts.clone())));
        }

        iter.close().await.map_err(|e| {
            tracing::error!(error = ?e, "Failed to close iterator during collection load");
            Error::Storage(e)
        })?;

        // Load collections from version_ids (new format)
        for (name, version_id) in name_version_pairs {
            let collection_key = CollectionKey::new(&version_id);
            match systemstore.get(&collection_key.bytes()).await {
                Ok(Some(data)) => {
                    let schema: CollectionVersion = serde_json::from_slice(&data).map_err(|e| {
                        tracing::error!(
                            error = ?e,
                            collection_name = %name,
                            version_id = %version_id,
                            "Failed to deserialize schema"
                        );
                        Error::collection_schema_json(
                            format!("failed to deserialize schema for collection '{}'", name),
                            e,
                        )
                    })?;
                    let mut schema = schema;
                    populate_collection_root_id(&systemstore, &mut schema).await?;
                    collections.push((name, Collection::new(schema, self.crdts.clone())));
                }
                Ok(None) => {
                    tracing::warn!(
                        collection_name = %name,
                        version_id = %version_id,
                        "Collection version_id found but definition missing"
                    );
                }
                Err(e) => {
                    return Err(Error::from(e));
                }
            }
        }

        self.catalog.populate(collections);
        Ok(())
    }

    /// Add a collection to the transaction-scoped cache.
    ///
    /// The key is derived from the collection's name to prevent key-name mismatches.
    pub fn cache_collection(&self, collection: Collection) {
        self.catalog.add(collection);
    }

    pub(crate) fn cache_collection_named(&self, name: &str, collection: Collection) {
        self.catalog.add_named(name, collection);
    }

    /// Invalidate a cached definition without deleting its staged creation.
    pub fn uncache_collection(&self, name: &str) {
        self.catalog.uncache(name);
    }

    /// Forget a collection that the transaction deleted or deactivated. `name`
    /// is its registered lookup name, while `collection_id` is its identity,
    /// which a rename does not change.
    pub(crate) fn forget_collection(&self, name: &str, collection_id: &str) {
        self.catalog.remove(name, collection_id);
    }

    /// Invalidate cached definitions while retaining live staged creations.
    pub(crate) fn invalidate_cached_collections(&self) {
        self.catalog.invalidate();
    }

    /// The collection `name` as this transaction has it cached, without
    /// loading it: the pinned version when one carries that name.
    pub fn cached_collection(&self, name: &str) -> Option<Collection> {
        self.catalog.get(name)
    }

    /// Pins `collection` (a version the request selected, possibly inactive)
    /// for the running request, so every lookup of its name answers it.
    pub fn pin_collection(&self, collection: Collection) {
        self.catalog.pin(collection);
    }

    /// Clears the running request's pin, so lookups answer the cache again.
    pub fn unpin_collection(&self) {
        self.catalog.unpin();
    }

    /// The version id of the collection version a request pinned in this
    /// transaction, when one is pinned: the request works through that
    /// version's fields, which no committed view describes.
    pub fn pinned_version(&self) -> Option<String> {
        self.catalog.pinned_version()
    }

    /// The collection the running request pinned, when it carries the name
    /// `name`.
    pub fn pinned_collection(&self, name: &str) -> Option<Collection> {
        self.catalog.pinned(name)
    }

    /// The names of the collections this transaction has cached.
    pub fn cached_collection_names(&self) -> Vec<String> {
        self.catalog.names()
    }

    /// Mark a collection as created inside this transaction.
    pub fn mark_collection_created(&self, collection: &CollectionVersion) {
        let definition = self
            .cached_collection(&collection.name)
            .filter(|cached| cached.version_id() == collection.version_id)
            .unwrap_or_else(|| Collection::new(collection.clone(), self.crdts().clone()));
        self.catalog.mark_created(&definition);
    }

    /// Check whether a collection was created inside this transaction.
    pub fn was_collection_created(&self, collection_id: &str) -> bool {
        self.catalog.was_created(collection_id)
    }

    /// The downsample collections created inside this transaction, which the
    /// database's own catalog does not hold until the commit.
    pub(crate) fn created_downsamples(&self) -> Vec<Collection> {
        self.catalog.created_downsamples()
    }

    /// Load the collection and its index-action state from this transaction's
    /// snapshot for an engine-owned write attempt. The expected schema version
    /// keeps a retry from applying a previously prepared document to a changed
    /// collection definition, while index-only updates (which preserve the
    /// version ID) use the current snapshot's write/query index sets.
    pub(crate) async fn load_collection_for_write_attempt(
        &self,
        name: &str,
        expected: &Collection,
    ) -> Result<Collection> {
        // An inactive version the request selected is written at that
        // version: pinned for this attempt, not reloaded as the active one.
        if !expected.schema().is_active {
            // A pin skips the name lookup, not the definition read. The
            // latter makes deletion conflict with an in-flight write.
            // A historical handle may lack live index actions. Pin the
            // snapshot's write set rather than comparing it to defaults.
            let pinned = self.persisted_collection_for_write(expected).await?;
            self.catalog.pin(pinned.clone());
            return Ok(pinned);
        }
        let systemstore = self.systemstore()?;
        // A lens that committed since `expected` was read is on the database's
        // handle. Without one to say so, or with a lens of this transaction's
        // own to find, the stored versions are read.
        // Only a collection with a `CodesOnly` index has a reading to refresh.
        let shared = expected
            .lens_reading_may_be_stale()
            .then(|| self.shared_collection_by_id(expected.collection_id()))
            .flatten();
        let collection = crate::collection::loader::load_collection_for_write_attempt(
            &systemstore,
            name,
            expected,
            expected.lens_reading_may_be_stale()
                && (shared.is_none() || self.has_staged_definitions()),
        )
        .await?;
        let collection = match shared {
            Some(shared) => collection.joined_lens_reading(&shared),
            None => collection,
        };
        self.catalog.add(collection.clone());
        Ok(collection)
    }

    /// Validate the active collection name and immutable schema through this
    /// transaction so concurrent DDL changes conflict at commit. A version
    /// the request pinned is written at that version, active or not, as Go
    /// writes through the selected collection: only its schema is validated.
    pub(crate) async fn validate_collection_for_write(
        &self,
        collection: &Collection,
    ) -> Result<()> {
        if self.catalog.pins(collection.version_id()) {
            return self.validate_collection_schema_for_write(collection).await;
        }
        let systemstore = self.systemstore()?;
        let version_id = systemstore
            .get(&CollectionNameKey::new(collection.name()).bytes())
            .await
            .map_err(Error::from)?
            .and_then(|bytes| String::from_utf8(bytes.into()).ok());
        if version_id.as_deref() != Some(collection.version_id()) {
            return Err(Error::CollectionNotFound(collection.name().to_string()));
        }
        drop(systemstore);
        self.validate_collection_schema_for_write(collection).await
    }

    /// Validate an immutable schema key for a remote merge, even if it is not
    /// the currently active version associated with its collection name.
    pub(crate) async fn validate_collection_schema_for_write(
        &self,
        collection: &Collection,
    ) -> Result<()> {
        let persisted = self.persisted_collection_for_write(collection).await?;
        if !persisted.same_index_statuses(collection) {
            return Err(Error::Other(format!(
                "cached index actions differ for collection '{}'",
                collection.name()
            )));
        }
        Ok(())
    }

    /// Check the immutable definition and load index actions in the same snapshot.
    async fn persisted_collection_for_write(&self, collection: &Collection) -> Result<Collection> {
        let systemstore = self.systemstore()?;
        let schema_bytes = systemstore
            .get(&CollectionKey::new(collection.version_id()).bytes())
            .await
            .map_err(Error::from)?
            .ok_or_else(|| Error::CollectionNotFound(collection.name().to_string()))?;
        // The definition this handle was serialized from, byte for byte, with
        // the root ID stored apart the same, is the handle's definition: it is
        // not parsed again, as the loader does not parse it. Its indexes are
        // already normalized, so the comparison below would find them equal.
        let exact = collection.definition_wire() == Some(schema_bytes.as_ref())
            && collection
                .schema()
                .indexes
                .iter()
                .all(|index| index.clone().normalized() == *index)
            && crate::collection::loader::exact_schema_wire_matches(
                collection,
                collection.version_id(),
                &schema_bytes,
                crate::collection::load_persisted_collection_short_id(
                    &systemstore,
                    collection.collection_id(),
                )
                .await?,
            );
        if exact {
            let statuses =
                crate::collection::IndexStatuses::load_for(&systemstore, collection.schema())
                    .await?;
            Ok(Collection::with_index_actions_reusing_schema(
                collection, &statuses,
            ))
        } else {
            let mut persisted_schema: CollectionVersion = serde_json::from_slice(&schema_bytes)
                .map_err(|error| {
                    Error::collection_schema_json(
                        format!(
                            "failed to deserialize schema for collection '{}'",
                            collection.name()
                        ),
                        error,
                    )
                })?;
            populate_collection_root_id(&systemstore, &mut persisted_schema).await?;
            let mut cached_schema = collection.schema().clone();
            cached_schema.indexes = cached_schema
                .indexes
                .into_iter()
                .map(schema::IndexDescription::normalized)
                .collect();
            if persisted_schema != cached_schema {
                return Err(Error::Other(format!(
                    "cached schema differs from persisted version '{}'",
                    collection.version_id()
                )));
            }
            let statuses =
                crate::collection::IndexStatuses::load_for(&systemstore, &persisted_schema).await?;
            Ok(Collection::with_index_actions_unwired(
                persisted_schema,
                &statuses,
                systemstore.crdts().clone(),
            ))
        }
    }

    /// Stage branchable collection ACP registration to run before commit.
    pub(crate) fn stage_collection_acp_registration(
        &self,
        context: &defra_core::RequestContext,
        acp: Arc<dyn acp::DocumentACP>,
        creator: identity::Did,
        schemas: Vec<CollectionVersion>,
    ) {
        if schemas.is_empty() {
            return;
        }
        self.catalog
            .owe(OwedAcpRegistration::new(context, acp, creator, schemas));
    }

    /// Run the staged collection ACP registrations whose ACP joins this
    /// transaction, and return the rest: an attempt cannot call out.
    pub(crate) async fn join_collection_acp_registrations(
        &self,
    ) -> Result<Vec<OwedAcpRegistration>> {
        let mut outside = Vec::new();
        for mut registration in self.catalog.take_owed() {
            match registration.acp.bind_transaction(self.acpstore()?) {
                Some(scoped) => {
                    registration.acp = scoped;
                    registration.run().await?;
                }
                None => outside.push(registration),
            }
        }
        Ok(outside)
    }

    async fn run_pending_collection_acp_registrations(&mut self) -> Result<()> {
        for mut registration in self.catalog.take_owed() {
            if let Some(scoped) = registration.acp.bind_transaction(self.acpstore()?) {
                registration.acp = scoped;
            }
            registration.run().await?;
        }
        Ok(())
    }

    // =========================================================================
    // Transaction Lifecycle Methods
    // =========================================================================

    /// Commit the transaction.
    ///
    /// Returns an error for explicit transactions - use `force_commit()` instead.
    /// Returns an error if the transaction is not active.
    pub async fn commit(mut self) -> Result<()> {
        if self.explicit {
            return Err(Error::ExplicitTxnMustUseForce);
        }

        if let Err(error) = self.run_pending_collection_acp_registrations().await {
            if let Err(discard_error) = self.discard_active_txn() {
                tracing::warn!(
                    error = %discard_error,
                    "failed to discard transaction after collection ACP registration error"
                );
            }
            return Err(error);
        }

        match self.txn.take() {
            Some(txn) => {
                txn.commit().await.map_err(Error::Datastore)?;
                Ok(())
            }
            None => Err(Error::TxnNotActive),
        }
    }

    /// Discard the transaction.
    ///
    /// Returns an error for explicit transactions - use `force_discard()` instead.
    /// Returns an error if the transaction is not active.
    pub fn discard(mut self) -> Result<()> {
        if self.explicit {
            return Err(Error::ExplicitTxnMustUseForce);
        }

        match self.txn.take() {
            Some(txn) => {
                txn.discard().map_err(Error::Datastore)?;
                Ok(())
            }
            None => Err(Error::TxnNotActive),
        }
    }

    /// Actually commit the transaction, even if explicit.
    ///
    /// This should only be called by the transaction creator.
    pub async fn force_commit(mut self) -> Result<()> {
        self.commit_without_fence().await
    }

    pub(crate) async fn force_commit_with_token(mut self, token: fence::CommitToken) -> Result<()> {
        self.set_commit_token(token);
        self.commit_without_fence().await
    }

    async fn commit_without_fence(&mut self) -> Result<()> {
        if let Err(error) = self.run_pending_collection_acp_registrations().await {
            if let Err(discard_error) = self.discard_active_txn() {
                tracing::warn!(
                    error = %discard_error,
                    "failed to discard transaction after collection ACP registration error"
                );
            }
            return Err(error);
        }
        match self.txn.take() {
            Some(txn) => {
                txn.commit().await.map_err(Error::Datastore)?;
                Ok(())
            }
            None => Err(Error::TxnNotActive),
        }
    }

    /// Actually discard the transaction, even if explicit.
    ///
    /// This should only be called by the transaction creator.
    pub fn force_discard(mut self) -> Result<()> {
        match self.txn.take() {
            Some(txn) => {
                txn.discard().map_err(Error::Datastore)?;
                Ok(())
            }
            None => Err(Error::TxnNotActive),
        }
    }

    fn discard_active_txn(&mut self) -> Result<()> {
        match self.txn.take() {
            Some(txn) => txn.discard().map_err(Error::Datastore),
            None => Err(Error::TxnNotActive),
        }
    }
}
