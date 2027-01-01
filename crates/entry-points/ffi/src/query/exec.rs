use std::ffi::c_char;

use crate::call::{self, DefraResultCallback, Reply};
use crate::ffi_entry;
use crate::helpers::{get_node_runner, get_rt};
use crate::state::{GraphQLSubscriptionState, GRAPHQL_SUBSCRIPTIONS, NODES};
use crate::target::{go_string, non_empty, resolve_caller, resolve_target, Caller, Target};
use crate::types::DefraResult;
use crate::{try_ffi, ERR_INVALID_NODE_HANDLE};

use super::{
    dac_bypass, subscription_accepts_collection, subscription_accepts_doc_id,
    subscription_collection_filter, subscription_collection_name_with_limits, subscription_doc_ids,
    subscription_to_scoped_query,
};

/// Executes a GraphQL request on a node, or in a transaction, as the
/// identity `identity_ptr` names (0 for none).
///
/// A query or mutation answers with status 0 and its GraphQL result as JSON,
/// `{"data": ..., "errors": [...]}`; GraphQL errors are part of that result.
/// A subscription answers with status 2 and the subscription's ID, which
/// `defra_subscription_poll` reads and `defra_subscription_close` ends.
/// Status 1 reports a request that could not run.
///
/// # Safety
///
/// Every string must be null or a valid null-terminated UTF-8 string;
/// `operation_name` and `variables` may be null or empty for none.
pub unsafe fn defra_query_execute(
    node_ptr: usize,
    query: *const c_char,
    identity_ptr: usize,
    operation_name: *const c_char,
    variables: *const c_char,
) -> DefraResult {
    ffi_entry! {
        let args = try_ffi!(ExecArgs::read(node_ptr, query, identity_ptr, operation_name, variables));
        call::wait(async move {
            Ok(match prepare(args).await {
                Ok(prepared) => DefraResult::from(respond(prepared.run().await)),
                Err(decided) => decided,
            })
        })
        .unwrap_or_else(DefraResult::error)
    }
}

/// [`defra_query_execute`] for a caller that is called back instead of
/// waiting: returns once the request is admitted (to the node's worker pool,
/// or, in a transaction, to its turn on the transaction), and `callback`
/// receives `context` and the result exactly once, as [`defra_query_execute`]
/// would return it, on the DefraDB thread that ran the request. In a
/// transaction, calls made on it before this one run first and calls made
/// after it (a commit included) wait for it. A request refused before it
/// runs (an invalid argument, a denied permission) and a subscription, which
/// answers at once with its ID, call it on the caller's thread before this
/// returns.
///
/// # Safety
///
/// As for [`defra_query_execute`]; the strings are read only before this
/// returns.
pub unsafe fn defra_query_execute_async(
    node_ptr: usize,
    query: *const c_char,
    identity_ptr: usize,
    operation_name: *const c_char,
    variables: *const c_char,
    callback: DefraResultCallback,
    context: usize,
) {
    let reply = Reply::new(callback, context);
    // A panic drops `reply`, which reports the call ended without a result.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        match ExecArgs::read(node_ptr, query, identity_ptr, operation_name, variables) {
            Ok(args) => call::detach(async move {
                match prepare(args).await {
                    Ok(Prepared::Node { runner, request }) => {
                        let done = move |response| reply.send(DefraResult::from(respond(response)));
                        runner.execute_then(request, Box::new(done)).await
                    }
                    Ok(prepared) => run_in_turn(prepared, reply),
                    Err(decided) => reply.send(decided),
                }
            }),
            Err(decided) => reply.send(decided),
        }
    }));
}

/// The response's GraphQL JSON.
fn respond(response: query::QueryResponse) -> Result<String, String> {
    serde_json::to_string(&response).map_err(|e| format!("failed to serialize response: {}", e))
}

/// An execute call's arguments, read from the caller's strings and handles
/// before the call returns.
struct ExecArgs {
    target: Target,
    caller: Caller,
    query: String,
    operation_name: Option<String>,
    variables: Option<String>,
}

impl ExecArgs {
    /// # Safety
    ///
    /// As for [`defra_query_execute`].
    unsafe fn read(
        node_ptr: usize,
        query: *const c_char,
        identity_ptr: usize,
        operation_name: *const c_char,
        variables: *const c_char,
    ) -> Result<Self, DefraResult> {
        Ok(Self {
            target: resolve_target(node_ptr)?,
            caller: resolve_caller(identity_ptr)?,
            query: go_string(query),
            operation_name: non_empty(operation_name),
            variables: non_empty(variables),
        })
    }
}

/// A request ready to run, on its node or in its transaction.
enum Prepared {
    Node {
        runner: std::sync::Arc<dyn query::QueryExecutor>,
        request: query::QueryRequest,
    },
    Txn {
        runner: std::sync::Arc<dyn query::QueryExecutor>,
        request: query::QueryRequest,
        handle: query::txn::TransactionHandle,
        /// The call's turn on the transaction, held until the request ends.
        turn: Target,
    },
}

impl Prepared {
    /// Runs the request: in a transaction, once the calls made on it before
    /// this one have run.
    async fn run(self) -> query::QueryResponse {
        match self {
            Prepared::Node { runner, request } => runner.execute(request).await,
            Prepared::Txn {
                runner,
                request,
                handle,
                turn,
            } => {
                turn.turn().await;
                let response = runner.execute_in_txn(request, &handle).await;
                drop(turn);
                response
            }
        }
    }
}

/// Answers `reply` with a transaction request's result once it has run, on
/// the network runtime, so the caller returns as soon as the request holds
/// its turn: calls made on the transaction before it run first, calls made
/// after it wait for it.
fn run_in_turn(prepared: Prepared, reply: Reply) {
    match crate::helpers::get_rt() {
        // A task the runtime refuses drops `reply`, which reports that the
        // call ended without a result.
        Ok(rt) => drop(rt.spawn(async move {
            reply.send(DefraResult::from(respond(prepared.run().await)));
        })),
        Err(error) => reply.send(error.into()),
    }
}

/// Checks an execute call and returns the request to run. `Err` is the
/// call's result when it is decided before any request runs: an error, or a
/// subscription's ID.
async fn prepare(args: ExecArgs) -> Result<Prepared, DefraResult> {
    let ExecArgs {
        target,
        caller,
        query: query_str,
        operation_name: op_name,
        variables: vars_str,
    } = args;
    let identity_str = caller.did.clone();
    let node_ptr = target.node();

    let did = match identity_str {
        Some(ref s) => match identity::Did::new(s) {
            Ok(d) => Some(d),
            Err(e) => return Err(DefraResult::error(format!("invalid identity DID: {}", e))),
        },
        None => None,
    };

    // The signer for block signing during mutations. Matches Go's
    // behavior: if signing is enabled and no explicit identity, fall back
    // to node identity for block signing.
    let (node_did, signing_enabled) = NODES
        .get(node_ptr, |state| {
            (state.identity_did(), state.signing_enabled)
        })
        .unwrap_or((None, false));
    let signing = defra_core::signing::resolve_signing_config_with_flag(
        identity_str.as_deref(),
        node_did.as_deref(),
        signing_enabled,
    );
    // The caller acts in the request's context, so DB-layer NAC checks
    // resolve it; a NAC admin/owner can read all documents.
    let context = caller
        .context()
        .with_txn(target.txn_id())
        .with_dac_bypass(dac_bypass(node_ptr, identity_str.as_deref()).await)
        .with_signing_session(signing);

    let variables = match vars_str {
        Some(vars) => Some(
            serde_json::from_str::<serde_json::Value>(&vars)
                .map_err(|e| DefraResult::error(format!("failed to parse variables: {}", e)))?,
        ),
        None => None,
    };

    if query_str.trim_start().starts_with("subscription") {
        return Err(subscribe(node_ptr, query_str, did, op_name, variables, context).await?);
    }

    // Go only generates the encrypted_<Collection> GraphQL field when P2P is
    // enabled, so without P2P such a query fails schema validation.
    if query_str.contains("encrypted_") {
        let has_p2p = NODES
            .get(node_ptr, |state| state.p2p.is_some())
            .unwrap_or(false);
        if !has_p2p {
            if let Some(start) = query_str.find("encrypted_") {
                let rest = &query_str[start..];
                let end = rest
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                let field_name = &rest[..end];
                return Err(DefraResult::error(format!(
                    "Cannot query field \"{}\" on type \"Query\".",
                    field_name
                )));
            }
            return Err(DefraResult::error(
                "Cannot query encrypted fields when P2P is disabled.",
            ));
        }
    }

    let runner = get_node_runner(node_ptr)?;
    let mut request = query::QueryRequest::new(query_str).with_context(context);
    if did.is_some() {
        request = request.with_identity(did);
    }
    if let Some(op) = op_name {
        request = request.with_operation_name(op);
    }
    if let Some(vars) = variables {
        request = request.with_variables(vars);
    }
    Ok(match target.txn_id() {
        None => Prepared::Node { runner, request },
        Some(id) => Prepared::Txn {
            runner,
            request,
            handle: query::txn::TransactionHandle::new(id.to_string()),
            turn: target,
        },
    })
}

/// Starts a GraphQL subscription and returns its status-2 result: the ID
/// `defra_subscription_poll` reads it by.
///
/// Subscription queries run again at event time, not poll time, so the
/// store state each result reflects is the event's: a service processes
/// events as they arrive, runs the query scoped to the changed document, and
/// buffers the GraphQL results for polling.
async fn subscribe(
    node_ptr: usize,
    query_str: String,
    did: Option<identity::Did>,
    op_name: Option<String>,
    variables: Option<serde_json::Value>,
    context: defra_core::RequestContext,
) -> Result<DefraResult, DefraResult> {
    // Validate before subscribing. The per-event path below can only log a
    // document it will always reject, leaving the caller polling an ID that
    // never yields.
    query::subscription::validate_subscription(&query_str, op_name.as_deref())
        .map_err(|error| DefraResult::error(error.to_string()))?;

    let mut subscription_check =
        query::QueryRequest::new(query_str.clone()).with_context(context.clone());
    if let Some(ref op_name) = op_name {
        subscription_check = subscription_check.with_operation_name(op_name.clone());
    }
    if let Some(ref variables) = variables {
        subscription_check = subscription_check.with_variables(variables.clone());
    }

    let (query_runner, query_limits) = NODES
        .get(node_ptr, |state| {
            (state.query_runner.clone(), state.query_limits)
        })
        .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE))?;
    query_runner
        .validate_subscription_request(&subscription_check)
        .await
        .map_err(|error| DefraResult::error(error.to_string()))?;
    let subscription = NODES
        .get(node_ptr, |state| {
            subscribe_updates(state.event_bus.as_ref())
        })
        .ok_or_else(|| DefraResult::error(ERR_INVALID_NODE_HANDLE))?;

    // The stable ID of the collection a plain root selection reads, resolved
    // once from the collection cache. Every other shape, a view and a name the
    // cache does not hold pass `None`, which skips nothing.
    let collection_id_filter = subscription_collection_name_with_limits(
        &query_str,
        variables.as_ref(),
        op_name.as_deref(),
        query_limits,
    )
    .and_then(|name| {
        NODES
            .get(node_ptr, |state| state.database.query_schema(&name))
            .flatten()
            .and_then(|schema| subscription_collection_filter(&schema))
    });
    let mut open = query::QueryRequest::new(query_str).with_context(context);
    open.identity = did;
    open.operation_name = op_name;
    open.variables = variables;
    start_subscription(
        node_ptr,
        subscription,
        query_runner,
        open,
        collection_id_filter,
    )
}

/// Closing on overflow wakes a reader even if there is no later update.
fn subscribe_updates(bus: &dyn events::Bus) -> events::Subscription {
    bus.subscribe_closing_on_overflow(&[events::EventName::Update])
}

/// Runs a validated subscription against its already registered update queue.
fn start_subscription(
    node_ptr: usize,
    mut subscription: events::Subscription,
    query_runner: std::sync::Arc<dyn query::QueryExecutor>,
    open: query::QueryRequest,
    collection_id_filter: Option<String>,
) -> Result<DefraResult, DefraResult> {
    let sub_id = subscription.id();
    let doc_ids_filter = subscription_doc_ids(
        &open.query,
        open.variables.as_ref(),
        open.operation_name.as_deref(),
    );
    let (result_tx, result_rx) = kovan_channel::bounded::<String>(256);

    let service = get_rt()?.spawn_service(async move {
        // Subscribed above, so the ID returns at once; the request then runs
        // once as a plain request, and an invalid one it refuses (a filter
        // naming an unknown field) is the subscription's only result, as Go's
        // stream's. A check that may pass later keeps the subscription.
        let response = query_runner.execute(open.clone()).await;
        match query::subscription::open_failure(&response) {
            Some(query::subscription::OpenFailure::Transient(error)) => {
                tracing::warn!(%error, "subscription open check failed transiently; keeping it");
            }
            Some(query::subscription::OpenFailure::Invalid(_)) => {
                let refused = query::QueryResponse {
                    data: None,
                    ..response
                };
                if let Ok(json) = serde_json::to_string(&refused) {
                    result_tx.send_async(json).await;
                }
                return;
            }
            None => {}
        }
        loop {
            let message = subscription.recv().await;
            // A drop closes the queue and wakes a reader that already drained
            // it. Check even on EOF, before filtering or querying another row.
            if subscription.check_and_reset_dropped() != 0 {
                let error =
                    query::QueryResponseError::new("subscription lost updates; resync required")
                        .with_code("RESYNC_REQUIRED");
                let response = query::QueryResponse::error(error);
                if let Ok(json) = serde_json::to_string(&response) {
                    result_tx.send_async(json).await;
                }
                return;
            }
            let Some(message) = message else {
                return;
            };
            let Some(update) = message.as_update() else {
                continue;
            };
            if !subscription_accepts_collection(
                collection_id_filter.as_deref(),
                update.observation_collection_id(),
            ) {
                continue;
            }
            let event_doc_id = update.doc_id.clone();
            if !subscription_accepts_doc_id(doc_ids_filter.as_deref(), &event_doc_id) {
                continue;
            }

            let event_cid = update.commit().map(ToString::to_string);
            let query_text = match subscription_to_scoped_query(
                &open.query,
                &event_doc_id,
                event_cid.as_deref(),
                open.operation_name.as_deref(),
            ) {
                Ok(query) => query,
                Err(error) => {
                    tracing::warn!(error = %error, "failed to scope subscription query");
                    continue;
                }
            };

            let mut request =
                query::QueryRequest::new(query_text).with_context(open.context.clone());
            request.identity = open.identity.clone();
            request.operation_name = open.operation_name.clone();
            request.variables = open.variables.clone();

            // The request carries its context, so it runs on this service's
            // own task.
            let response = query_runner.execute(request).await;

            // An invalid request (kept past a transient open check) is the
            // last result; a filter that excluded the document leaves none.
            let refused = query::subscription::update_refused(&response);
            if !refused && !crate::subscription::response_has_data(&response) {
                continue;
            }

            if let Ok(json) = serde_json::to_string(&response) {
                result_tx.send_async(json).await;
            }
            if refused {
                return;
            }
        }
    });

    let id = GRAPHQL_SUBSCRIPTIONS.insert(GraphQLSubscriptionState {
        result_receiver: result_rx,
        node_handle: node_ptr,
        event_sub_id: sub_id,
        service,
    });
    Ok(DefraResult::subscription(id.to_string()))
}

#[cfg(test)]
mod tests;
