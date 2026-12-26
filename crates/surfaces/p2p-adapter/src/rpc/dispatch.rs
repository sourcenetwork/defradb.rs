//! Runs one call in the core as the caller its token proves.

use std::sync::Arc;

use db::client::serve::{self, COLLECTION_MANAGEMENT_OFF};
use defra_core::{RequestContext, TxnId, P2P_API_REFUSED};
use identity::auth::{authenticate_signing_key_only, Caller, DelegationCheck, Rejection};
use p2p::transport::PeerId;
use query::error::{ErrorAnswer, TransactionError};
use query::executor::{
    QueryExecutor, QueryRequest, QueryResponse, QueryResponseError,
    SUBSCRIPTION_NEEDS_SSE_ERROR_CODE,
};
use query::txn::WriteOutcome;
use query::write_outcome::{graphql_is_write, mark_write_error_outcome};
use query::{QueryError, TransactionHandle};

use super::admission::Admission;
use super::frame::{Call, Failure, Operation};
use super::places::Place;
use super::store_backup::StoreBackupOperation;

/// What a write that asks for the node's signature is told.
pub const NODE_DOES_NOT_SIGN: &str =
    "the node does not sign writes received over P2P: sign with your own identity";

/// What an unsigned write is told on a node in Vera mode.
pub const VERA_NEEDS_SIGNATURE: &str =
    "this node is in Vera mode and signs every block it writes: \
                                        sign with your own identity";

/// What the calls of peers run on.
#[derive(Clone)]
pub struct RpcService {
    pub database: Arc<db::DB>,
    pub executor: Arc<dyn QueryExecutor>,
    /// Recognizes the delegations the node's document access control takes.
    pub client: Arc<dyn db::Client>,
    /// The node's P2P operations, bound to each caller before they run.
    pub p2p: Arc<dyn crate::P2POperations>,
    /// The one audience a token must name.
    pub local_peer_id: String,
    /// The node is in Vera mode, where every block is signed and the document
    /// access provider is remote.
    pub signed_writes_only: bool,
    /// The node serves collection management, as its HTTP API is set to.
    pub collection_management: bool,
    /// The limits a subscription's text is held to, as over HTTP.
    pub query_limits: query::QueryLimits,
    /// The options the node's host reports on `node/options`, as sanitized
    /// for its HTTP API: a peer is told no more than an HTTP caller.
    pub node_options: Option<Arc<serde_json::Map<String, serde_json::Value>>>,
    /// The DID the node signs with, which `node/identity` reports.
    pub node_identity_did: Option<String>,
    /// What a purge asks, the one the node's HTTP API asks.
    pub purge: Option<Arc<dyn db::client::serve::PurgeOperations>>,
    /// What bounds a backup upload: the HTTP API's.
    pub backup_limits: db::client::serve::BackupLimits,
}

/// Why a token was refused, in the words of its check.
#[derive(Debug, thiserror::Error)]
enum TokenRefused {
    #[error(transparent)]
    Token(identity::Error),
    #[error("Token verification failed: {0}")]
    Delegation(db::Error),
}

impl From<Rejection> for TokenRefused {
    fn from(rejection: Rejection) -> Self {
        Self::Token(rejection.into())
    }
}

struct Delegations<'client>(&'client dyn db::Client);

impl DelegationCheck for Delegations<'_> {
    type Error = TokenRefused;

    fn caller_of_delegation(&self, token: &str) -> Option<Result<Caller, TokenRefused>> {
        let caller = self.0.caller_of_delegation(token)?;
        Some(caller.map_err(TokenRefused::Delegation))
    }
}

/// The result of a call.
pub(crate) struct Answer {
    pub(crate) body: Vec<u8>,
    /// The transaction the call began, which ends with this value unless its
    /// caller was [told](Begun::told) its ID.
    pub(crate) begun: Option<Begun>,
}

impl From<Vec<u8>> for Answer {
    fn from(body: Vec<u8>) -> Self {
        Self { body, begun: None }
    }
}

/// A transaction whose caller does not know its ID yet.
pub(crate) struct Begun {
    executor: Arc<dyn QueryExecutor>,
    context: RequestContext,
    handle: Option<TransactionHandle>,
}

impl Begun {
    pub(crate) fn told(mut self) {
        self.handle = None;
    }
}

impl Drop for Begun {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.executor.abandon_txn(&self.context, &handle);
        }
    }
}

impl RpcService {
    /// The result of the call `body` holds, sent by `peer`. A peer this node
    /// does not serve is told only that, whatever it sent. The operation reads
    /// the same rule again in the transaction it runs in. A call whose list is
    /// past the limit is refused once decoded, and one that is a store backup
    /// create with no place left for `peer` once its token is checked, in both
    /// before anything reads the store.
    pub(crate) async fn answer(
        &self,
        peer: &PeerId,
        body: &[u8],
        admission: &Admission,
    ) -> Result<Answer, Failure> {
        self.database
            .require_node_acp(&RequestContext::default().with_remote_peer(peer.as_str()))
            .await
            .map_err(|error| refused(error.to_string()))?;
        let call = Call::<Operation>::decode(body)?;
        let writes = call.operation.may_write();
        admission.list(call.operation.longest_list(), writes)?;
        let context = self.context(peer, call.token.as_deref())?;
        // After the token is checked, so a caller that is no one does not take a
        // place from one that is, and before the store is read.
        let place = match &call.operation {
            Operation::StoreBackup(StoreBackupOperation::Create) => {
                Some(admission.backup(peer, writes)?)
            }
            _ => None,
        };
        if self.database.serves_unguarded(&context).await {
            telemetry::record_p2p_rpc_unguarded_request();
        }
        self.run(&context, call.txn, call.operation, place).await
    }

    /// The result of `operation` as the caller `context` names, without the
    /// check `answer` makes first of whether this node serves the peer. It
    /// lets a test show that the core refuses a peer's call by itself.
    #[doc(hidden)]
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "the refusal a peer is sent as the node writes it, which a test reads as it is"
        )
    )]
    pub async fn run_in_core(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: Operation,
    ) -> Result<Vec<u8>, Failure> {
        Ok(self.run(context, txn, operation, None).await?.body)
    }

    /// Who acts: the identity `token` proves, or no one. Marked as sent by
    /// `peer`, so every decision in the core requires node access control, and
    /// carrying no signer: the node's key never signs a peer's write.
    pub(super) fn context(
        &self,
        peer: &PeerId,
        token: Option<&str>,
    ) -> Result<RequestContext, Failure> {
        let authenticated = authenticate_signing_key_only(
            token,
            &[self.local_peer_id.as_str()],
            &Delegations(self.client.as_ref()),
        )
        .map_err(|error| Failure::new(403, error.to_string()))?;
        Ok(authenticated
            .context
            .with_signing_override(Some(false))
            .with_remote_peer(peer.as_str()))
    }

    /// Runs `operation`; a `place` it holds is kept until the work on the
    /// worker ends, even if the caller leaves before.
    async fn run(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: Operation,
        place: Option<Place>,
    ) -> Result<Answer, Failure> {
        match operation {
            Operation::Graphql {
                query,
                operation_name,
                variables,
                enable_signing,
            } => {
                let mut request = QueryRequest::new(query).with_context(context.clone());
                request.operation_name = operation_name.filter(|name| !name.is_empty());
                request.variables = variables;
                let body = self.graphql(context, txn, request, enable_signing).await?;
                Ok(body.into())
            }
            Operation::BeginTransaction { read_only } => {
                if txn.is_some() {
                    return Err(Failure::new(
                        400,
                        "beginning a transaction cannot run in a transaction",
                    ));
                }
                live(context)?;
                let handle = self
                    .executor
                    .begin_txn_as(context, read_only)
                    .await
                    .map_err(failed)?;
                let begun = Begun {
                    executor: self.executor.clone(),
                    context: context.clone(),
                    handle: Some(handle.clone()),
                };
                let id: TxnId = handle.to_string().parse().map_err(|_| bad_txn_id())?;
                Ok(Answer {
                    body: json(&serde_json::json!({ "id": id.encoded() }))?,
                    begun: Some(begun),
                })
            }
            Operation::CommitTransaction => {
                let handle = named(txn)?;
                live(context)?;
                self.executor
                    .commit_txn_as(context, &handle)
                    .await
                    .map_err(failed)?;
                Ok(Vec::new().into())
            }
            Operation::DiscardTransaction => {
                let handle = named(txn)?;
                live(context)?;
                self.executor
                    .discard_txn_as(context, &handle)
                    .await
                    .map_err(failed)?;
                Ok(Vec::new().into())
            }
            Operation::TransactionOutcome => {
                let handle = named(txn)?;
                live(context)?;
                let outcome = match self.executor.txn_outcome_as(context, &handle).await {
                    Ok(outcome) => outcome.as_str(),
                    Err(QueryError::Transaction(TransactionError::NotFound(_))) => {
                        WriteOutcome::Unknown.as_str()
                    }
                    Err(error) => return Err(failed(error)),
                };
                Ok(json(&serde_json::json!({ "outcome": outcome }))?.into())
            }
            // On the network edge, where the network's own work belongs.
            Operation::Network(operation) => {
                live(context)?;
                super::schema::outside_txn(&txn, "this P2P network operation")?;
                Ok(self.run_network(context, operation).await?.into())
            }
            // On a worker, where one that started runs to its end: a caller
            // that leaves does not stop it between its commit and what follows.
            // One that asks a remote provider, or reads no more of the store
            // than its permission, stays on the network edge, as over HTTP.
            operation => {
                live(context)?;
                self.serves(&operation)?;
                let (service, context) = (self.clone(), context.clone());
                let on_edge = match &operation {
                    Operation::Access(access) => self.signed_writes_only && access.asks_provider(),
                    Operation::Node(node) => !node.reads_store(),
                    _ => false,
                };
                workers::run_on(
                    self.database.pool().filter(|_| !on_edge),
                    workers::Target::LeastLoaded,
                    move || async move {
                        let _place = place;
                        match operation {
                            Operation::Access(operation) => {
                                service.run_access(&context, txn, operation).await
                            }
                            Operation::Node(operation) => {
                                service.run_node(&context, txn, operation).await
                            }
                            Operation::StoreBackup(operation) => {
                                service.run_store_backup(&context, txn, operation).await
                            }
                            operation => service.run_schema(&context, txn, operation).await,
                        }
                    },
                )
                .await
                .map_err(|error| Failure::from(ErrorAnswer::from(&db::Error::from(error))))?
                .map(Answer::from)
            }
        }
    }

    /// Refuses an operation this node is not set to run for a peer.
    fn serves(&self, operation: &Operation) -> Result<(), Failure> {
        if let Operation::DeleteCollections { names, .. } = operation {
            serve::CollectionNames::check(names)?;
        }
        if !self.collection_management && operation.manages_collections() {
            return Err(Failure::new(503, COLLECTION_MANAGEMENT_OFF));
        }
        match self.signed_writes_only && operation.may_write_blocks() {
            true => Err(Failure {
                outcome: Some(WriteOutcome::Aborted),
                ..Failure::new(400, VERA_NEEDS_SIGNATURE)
            }),
            false => Ok(()),
        }
    }

    async fn graphql(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        mut request: QueryRequest,
        enable_signing: Option<bool>,
    ) -> Result<Vec<u8>, Failure> {
        let is_write = graphql_is_write(&request.query, request.operation_name.as_deref());
        if is_write {
            let refusal = match (self.signed_writes_only, enable_signing) {
                (_, Some(true)) => Some(NODE_DOES_NOT_SIGN),
                (true, _) => Some(VERA_NEEDS_SIGNATURE),
                (false, _) => None,
            };
            if let Some(refusal) = refusal {
                return Err(Failure {
                    outcome: Some(WriteOutcome::Aborted),
                    ..Failure::new(400, refusal)
                });
            }
        }
        request.identity = context
            .identity()
            .map(|did| identity::Did::new_unchecked(did.to_owned()));
        let response = match txn {
            Some(id) => {
                let Ok(txn) = id.parse::<TxnId>() else {
                    let error = QueryResponseError::new(format!("Invalid transaction ID: {id}"));
                    let error = match is_write {
                        true => error.with_outcome(WriteOutcome::Aborted),
                        false => error,
                    };
                    return json(&QueryResponse::error(error));
                };
                let handle = TransactionHandle::new(txn.to_string());
                self.executor.execute_in_txn(request, &handle).await
            }
            None => query::autocommit::execute(self.executor.as_ref(), request).await,
        };
        answered(response, is_write)
    }
}

/// The body a GraphQL response is answered with: the JSON of the response, as
/// over HTTP, or the refusal of a node that does not serve the caller.
pub(super) fn answered(mut response: QueryResponse, is_write: bool) -> Result<Vec<u8>, Failure> {
    if let Some(error) = response
        .errors
        .iter()
        .find(|error| error.message == P2P_API_REFUSED)
    {
        return Err(refused(error.message.clone()));
    }
    mark_write_error_outcome(&mut response, is_write);
    if response
        .errors
        .iter()
        .any(|error| error.code() == Some(SUBSCRIPTION_NEEDS_SSE_ERROR_CODE))
    {
        return Err(Failure::new(406, "invalid subscription transport"));
    }
    if response.is_transaction_conflict() {
        telemetry::record_escaped_conflict("p2p-rpc");
    }
    json(&response)
}

pub(super) fn failed(error: QueryError) -> Failure {
    ErrorAnswer::from(&error).into()
}

pub(super) fn refused(text: String) -> Failure {
    ErrorAnswer::of_message(text).into()
}

pub(super) fn bad_txn_id() -> Failure {
    Failure::new(400, "invalid transaction id")
}

pub(super) fn txn_id(id: &str) -> Result<TxnId, Failure> {
    id.parse().map_err(|_| bad_txn_id())
}

/// The transaction an operation on one names.
fn named(txn: Option<String>) -> Result<TransactionHandle, Failure> {
    let id = txn.ok_or_else(bad_txn_id)?;
    Ok(TransactionHandle::new(txn_id(&id)?.to_string()))
}

/// Refuses a call whose token expired since it was accepted: one accepted
/// within the clock skew still acts only before its `exp`. A query is refused
/// the same way where it is run.
pub(super) fn live(context: &RequestContext) -> Result<(), Failure> {
    match context.authorization_valid_now() {
        true => Ok(()),
        false => Err(Failure::new(
            403,
            "request authorization expired before dispatch",
        )),
    }
}

pub(super) fn json<T>(value: &T) -> Result<Vec<u8>, Failure>
where
    T: serde::Serialize,
{
    serde_json::to_vec(value).map_err(|error| Failure::new(500, error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Counts the transactions it is told to abandon, and does nothing else.
    #[derive(Default)]
    struct Abandoned(AtomicUsize);

    #[async_trait::async_trait]
    impl QueryExecutor for Abandoned {
        fn abandon_txn(&self, _: &RequestContext, handle: &TransactionHandle) {
            assert_eq!(handle.as_str(), "7");
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        async fn execute(&self, _: QueryRequest) -> QueryResponse {
            unimplemented!()
        }

        async fn execute_in_txn(&self, _: QueryRequest, _: &TransactionHandle) -> QueryResponse {
            unimplemented!()
        }

        async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
            unimplemented!()
        }

        async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            unimplemented!()
        }

        async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            unimplemented!()
        }

        async fn schema(&self) -> query::Result<String> {
            unimplemented!()
        }
    }

    #[test]
    fn a_transaction_ends_unless_its_caller_was_told_its_id() {
        let executor = Arc::new(Abandoned::default());
        let begun = || Begun {
            executor: executor.clone(),
            context: RequestContext::ambient(),
            handle: Some(TransactionHandle::new("7".to_owned())),
        };
        begun().told();
        assert_eq!(executor.0.load(Ordering::SeqCst), 0);
        drop(begun());
        assert_eq!(executor.0.load(Ordering::SeqCst), 1);
    }

    /// The refusal reads the same wherever it comes up, and one of a commit
    /// also says that nothing was committed.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
    fn a_commit_refused_while_access_control_is_off_says_so_and_that_it_did_not_run() {
        let commit = TransactionError::commit_refused(P2P_API_REFUSED);
        assert_eq!(
            failed(commit.into()),
            Failure {
                outcome: Some(WriteOutcome::Aborted),
                ..Failure::new(403, P2P_API_REFUSED)
            }
        );
        let any = Failure::new(403, P2P_API_REFUSED);
        assert_eq!(refused(P2P_API_REFUSED.to_owned()), any);
        assert_eq!(failed(QueryError::access_refused(P2P_API_REFUSED)), any);
    }
}
