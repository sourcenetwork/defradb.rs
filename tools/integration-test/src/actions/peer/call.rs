use crate::actions::peer::support::{addresses_of, failed};
use crate::scenario::identity::private_key_hex;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use cli::commands::client::http_client::mint_manage_token;
use defra_node::QueryRequest;
use defra_p2p_adapter::rpc::frame::Operation;
use defra_p2p_adapter::rpc::CallError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// One operation of the node API a peer is asked to run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerOperation {
    Request(String),
    /// A request that asks the peer to sign what it writes.
    SignedRequest(String),
    Begin,
    Commit,
    Discard,
    Outcome,
    /// Any other operation of the node API: collections, indexes, lenses,
    /// views and access control. It answers its body as JSON, `null` when it has none.
    Api(Box<Operation>),
    /// An `Api` operation written as JSON, whose strings may name captures.
    /// It must be an operation: the test fails, not the peer, when it is not.
    ApiJson(Value),
    /// An operation sent as written, which the peer alone decides is one of
    /// its own, so its refusal of one it does not know is the peer's.
    Raw(Value),
}

/// Runs `operation` on `target` over P2P, from this node, as the client
/// identity: its token names the target, or `token_for` when that is set.
/// Without an identity the call carries no token. A transaction the peer
/// begins joins the test's, and `txn` names one by the order it began.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallPeer {
    pub target: String,
    pub operation: PeerOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_for: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The rest of the peer's refusal, checked with `expected_error`: the
    /// `status` its HTTP API answers with, the `code` and the write `outcome`.
    /// An array names the values a field may have.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_refusal: Value,
    /// An `Api` operation is asked of the target's HTTP API too, by the same
    /// identity,
    /// and the action fails unless the status, the body and, on a refusal,
    /// the message, code and outcome are the same. A difference fails the
    /// test whatever error it expects. In a transaction the HTTP side runs in
    /// one of its own, opened for the call and discarded, so the operation is
    /// the first of its transaction. A write that succeeds runs twice on one
    /// node outside a transaction: name `http_node` for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_as_http: bool,
    /// The node whose HTTP API `same_as_http` asks, the target unless another
    /// is named. A second node that the same steps prepared answers a write
    /// that would change the target's answer to a second run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_node: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Default for CallPeer {
    fn default() -> Self {
        Self {
            target: String::new(),
            operation: PeerOperation::Begin,
            txn: None,
            token_for: None,
            expected_data: Value::Null,
            expected_error: None,
            expected_refusal: Value::Null,
            same_as_http: false,
            http_node: None,
            common: Common::default(),
        }
    }
}

impl CallPeer {
    /// `error` as the action's failure: the peer's message, once the rest of
    /// its refusal is as expected.
    fn refused(&self, error: CallError) -> Failure {
        refusal(&self.expected_refusal, error)
    }
}

/// `error` as an action's failure: the peer's message, once the rest of its
/// refusal is as `expected` says (nothing is checked when it is null).
pub(super) fn refusal(expected: &Value, error: CallError) -> Failure {
    if !expected.is_null() {
        let got = match &error {
            CallError::Refused(refusal) => json!({
                "status": refusal.status,
                "code": refusal.code,
                "outcome": refusal.outcome,
            }),
            other => json!(other.to_string()),
        };
        if !expected.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match value.as_array() {
                Some(either) => either.contains(&got[key]),
                None => got[key] == *value,
            })
        }) {
            return Failure::Contradicted(format!("refused with {got}, not {expected}"));
        }
    }
    failed(error)
}

fn address(state: &State, node: &str) -> crate::Result<String> {
    let found = address_of(state, node)?;
    if state.peer_id_only.contains(node) {
        let id = found.split_once('@').map_or(found.as_str(), |(id, _)| id);
        return Ok(id.to_owned());
    }
    Ok(found)
}

fn address_of(state: &State, node: &str) -> crate::Result<String> {
    match addresses_of(state, &[node]) {
        Ok(addresses) => addresses.into_iter().next(),
        Err(error) => match state.peer_addresses.get(node) {
            Some(known) => Some(known.clone()),
            None => return Err(error),
        },
    }
    .ok_or_else(|| Failure::operation(format!("{node} has no P2P address")))
}

/// The client of `target`'s node API that the node `common` names, as the
/// client identity of `common`: its token names `audience`, which is `target`
/// unless another node is given. Without an identity the client has no token.
pub(super) fn peer_client(
    state: &State,
    common: &Common,
    action: &str,
    target: &str,
    audience: Option<&str>,
) -> crate::Result<defra_p2p_adapter::rpc::RpcClient> {
    let token = match common.client_identity(action)? {
        None => None,
        Some(identity) => {
            let (peer, _) =
                defra_pinc::parse_public_peer_addr(&address(state, audience.unwrap_or(target))?)
                    .map_err(failed)?;
            Some(mint_manage_token(&private_key_hex(identity), &peer.to_string()).map_err(failed)?)
        }
    };
    state
        .node(common.node())?
        .core()
        .ok_or_else(|| Failure::unsupported("a call from a node in another process"))?
        .peer_client(&address(state, target)?, token)
        .map_err(failed)
}

impl Op for CallPeer {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    /// Keeps the address of the target, so a call can be sent to it after the
    /// test stopped it.
    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        let address = address(state, &self.target)?;
        state.peer_addresses.insert(self.target.clone(), address);
        let data = self.run(state)?;
        if !self.expected_refusal.is_null() {
            return Err(Failure::Contradicted(format!("not refused: {data}")));
        }
        Ok(data)
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let client = peer_client(
            state,
            &self.common,
            Self::name(),
            &self.target,
            self.token_for.as_deref(),
        )?;
        let txn = match self.txn {
            Some(index) => Some(
                state
                    .txns
                    .get(index)
                    .ok_or_else(|| Failure::operation(format!("no transaction {index}")))?,
            ),
            None => None,
        };
        let named = || txn.ok_or_else(|| Failure::operation("no transaction named".into()));
        let request = |query: &str, signed: bool| -> crate::Result<Value> {
            let mut request = QueryRequest::new(query);
            if signed {
                request.context = request.context.with_signing_override(Some(true));
            }
            let response = state
                .block_on(client.execute(request, txn))
                .map_err(|error| self.refused(error))?;
            if !self.expected_refusal.is_null() && response.has_errors() {
                return Err(Failure::Contradicted("failed, but was not refused".into()));
            }
            match response.errors.first() {
                Some(error) => Err(failed(&error.message)),
                None => Ok(response.data.unwrap_or_default()),
            }
        };
        match &self.operation {
            PeerOperation::Request(query) => request(query, false),
            PeerOperation::SignedRequest(query) => request(query, true),
            PeerOperation::Begin => {
                let id = state
                    .block_on(client.begin_transaction(false))
                    .map_err(|error| self.refused(error))?;
                state.txns.push(id);
                Ok(json!({}))
            }
            PeerOperation::Commit => state
                .block_on(client.commit_transaction(named()?))
                .map(|()| json!({}))
                .map_err(|error| self.refused(error)),
            PeerOperation::Discard => state
                .block_on(client.discard_transaction(named()?))
                .map(|()| json!({}))
                .map_err(|error| self.refused(error)),
            PeerOperation::Api(_) | PeerOperation::ApiJson(_) => {
                let operation = &match &self.operation {
                    PeerOperation::ApiJson(operation) => serde_json::from_value(operation.clone())
                        .map_err(|error| {
                            Failure::Contradicted(format!(
                                "not an operation of the node API: {error}"
                            ))
                        })?,
                    PeerOperation::Api(operation) => (**operation).clone(),
                    _ => unreachable!("matched above"),
                };
                let answer = state.block_on(client.call(txn, operation.clone()));
                if self.same_as_http {
                    let peer = match &answer {
                        Ok(body) => Ok(body.as_slice()),
                        Err(CallError::Refused(refusal)) => Err(refusal),
                        Err(other) => return Err(Failure::Contradicted(other.to_string())),
                    };
                    super::http_twin::same_as_http(
                        state,
                        self.http_node.as_deref().unwrap_or(&self.target),
                        operation,
                        txn.is_some(),
                        self.common.client_identity(Self::name())?,
                        peer,
                    )
                    .map_err(|failure| Failure::Contradicted(failure.to_string()))?;
                }
                let body = answer.map_err(|error| self.refused(error))?;
                if super::http_twin::answers_text(operation) {
                    return Ok(Value::String(String::from_utf8_lossy(&body).into_owned()));
                }
                match body.is_empty() {
                    true => Ok(Value::Null),
                    false => serde_json::from_slice(&body).map_err(failed),
                }
            }
            PeerOperation::Raw(operation) => {
                let body = state
                    .block_on(client.call_raw(txn, operation.clone()))
                    .map_err(|error| self.refused(error))?;
                match body.is_empty() {
                    true => Ok(Value::Null),
                    false => serde_json::from_slice(&body).map_err(failed),
                }
            }
            PeerOperation::Outcome => state
                .block_on(client.transaction_outcome(named()?))
                .map(|outcome| json!({ "outcome": outcome }))
                .map_err(|error| self.refused(error)),
        }
    }
}

impl Action for CallPeer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
