use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The failure to inject at a transaction commit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitFault {
    /// Refuse one transaction before it attempts the storage commit.
    BeforeCommit,
    /// `EIO`: the commit answers HTTP 500.
    #[default]
    Io,
    /// `ENOSPC`: the commit answers HTTP 507.
    StorageFull,
}

/// Arms a before-commit refusal on one transaction, or a WAL sync failure
/// for a node started with `commitFault` until it restarts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArmCommitFault {
    /// The target of `BeforeCommit`. WAL sync faults ignore this field.
    #[serde(default)]
    pub txn: usize,
    #[serde(default)]
    pub fault: CommitFault,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ArmCommitFault {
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
        self.common.plain(Self::name())?;
        let node = state.node(self.common.node())?;
        if self.fault == CommitFault::BeforeCommit {
            let rust_node = node
                .core()
                .ok_or_else(|| Failure::unsupported("before-commit faults need the node core"))?;
            let identity = self.common.client_identity(Self::name())?;
            let id = state
                .txns
                .get(self.txn)
                .ok_or_else(|| Failure::operation(format!("no transaction {}", self.txn)))?;
            let context = state.context_as(None, identity);
            state
                .block_on(db::DbTransactionRegistry::arm_next_commit_refusal_as(
                    rust_node.txn_registry(),
                    &context,
                    &id.to_string(),
                ))
                .map_err(|error| Failure::operation(error.to_string()))?;
            return Ok(json!({}));
        }
        let env = node.spec.fault.as_ref().ok_or_else(|| {
            Failure::operation(format!(
                "node {} was not started with commitFault",
                self.common.node()
            ))
        })?;
        env.arm(match self.fault {
            CommitFault::BeforeCommit => unreachable!("handled above"),
            CommitFault::Io => storage::testing::Fault::Io,
            CommitFault::StorageFull => storage::testing::Fault::StorageFull,
        });
        Ok(json!({}))
    }
}

impl Action for ArmCommitFault {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
