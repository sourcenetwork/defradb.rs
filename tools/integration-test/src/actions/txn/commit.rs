use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_core::TxnId;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `transaction.commit` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxnCommit {
    pub txn: usize,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_outcome: Option<query::CommitOutcome>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for TxnCommit {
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
        let id = self.id(state)?;
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(None, identity),
        );
        let result = state.block_on(scope.scoped(&node).with_transaction(id).commit());
        if let Some(expected) = self.expected_outcome {
            let actual = result
                .as_ref()
                .map_or_else(defra_node::Error::commit_outcome, |()| {
                    query::CommitOutcome::Committed
                });
            assert_eq!(actual, expected);
        }
        result
            .map(|()| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl TxnCommit {
    /// The ID of the transaction the action names.
    fn id(&self, state: &State) -> Result<TxnId, Failure> {
        state
            .txns
            .get(self.txn)
            .ok_or_else(|| Failure::operation(format!("no transaction {}", self.txn)))
    }
}

impl Action for TxnCommit {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for TxnCommit {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let id = action.id(state)?.to_string();
            let result = state.http_as(action.common.node(), identity, |client| async move {
                client.tx_commit(&id).await
            })?;
            if let Some(expected) = action.expected_outcome {
                let actual = match &result {
                    Ok(()) => query::CommitOutcome::Committed,
                    Err(cli::error::Error::Commit { outcome, .. }) => *outcome,
                    Err(error) => panic!("commit error lacks its outcome: {error}"),
                };
                assert_eq!(actual, expected);
            }
            result
                .map(|()| json!({}))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for TxnCommit {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let id = action.id(state)?.to_string();
            state
                .defra_client_as(action.common.node(), None, identity, &["tx", "commit", &id])
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}
