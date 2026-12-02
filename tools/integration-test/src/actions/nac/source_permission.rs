use crate::client_type::ClientType;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Stage one edge of a node permission's source graph in transaction `txn`:
/// `TxnNode::change_nac_source_permission` in process and
/// `POST /acp/node/source-permission` over HTTP. The edge hangs under
/// `parent_source`, or under the node when unset, and names the source
/// `source` or, when unset, the target actor. Go's parity pin has no
/// permission sources and `defra client` no command for them, so go-http and
/// the CLI do not run it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeNACSourcePermission {
    pub txn: usize,
    /// The node permission's wire name, such as `delete-document`.
    pub permission: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_identity_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl ChangeNACSourcePermission {
    fn edge(&self, state: &State) -> Result<query::txn::SourcePermission, Failure> {
        let (subject_kind, subject) = match &self.source {
            Some(source) => ("source", source.clone()),
            None => (
                "actor",
                super::target_actor(
                    Self::name(),
                    self.target_actor.as_deref(),
                    self.target_identity_seed,
                    None,
                    state,
                )?,
            ),
        };
        Ok(query::txn::SourcePermission {
            permission: self.permission.clone(),
            parent_source: self.parent_source.clone(),
            subject_kind: subject_kind.into(),
            subject,
            delete: self.delete,
        })
    }
}

impl Op for ChangeNACSourcePermission {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let identity = self.common.client_identity(Self::name())?;
        let edge = self.edge(state)?;
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as(Some(self.txn), identity);
        let txn = scope.txn.expect("a numbered transaction has an ID");
        state
            .block_on(
                scope
                    .scoped(&node)
                    .with_transaction(txn)
                    .change_nac_source_permission(&edge),
            )
            .map(|changed| json!({ "changed": changed }))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for ChangeNACSourcePermission {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for ChangeNACSourcePermission {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            if state.client_type() == ClientType::GoHttp {
                return Err(Failure::unsupported(
                    "node permission sources under GoHttp: Go's parity pin has none",
                ));
            }
            let identity = action.common.client_identity(Self::name())?;
            let edge = action.edge(state)?;
            let txn = state
                .txn_id(Some(action.txn))
                .expect("a numbered transaction has an ID");
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.nac_change_source_permission(&txn, &edge).await
                })?
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for ChangeNACSourcePermission {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |_, _| {
            Err(Failure::unsupported(
                "node permission sources through the CLI: `defra client` has no command for them",
            ))
        });
    }
}
