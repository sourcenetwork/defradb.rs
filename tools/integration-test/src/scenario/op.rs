use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use super::common::Common;
use crate::test_case::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Operation,
    TransactionConflict,
    Unsupported,
}

pub use crate::Error as Failure;

/// One op of the scenario protocol: its own fields, its expectation and its
/// shared options, and how it runs. An op the client cannot do yet keeps the
/// default `run`, which fails with `unsupported op`.
pub trait Op:
    Clone + Debug + Default + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static
{
    /// The action's name, for messages.
    fn name() -> &'static str {
        let full = std::any::type_name::<Self>();
        full.rsplit("::").next().unwrap_or(full)
    }

    /// The op answers with a GraphQL response whose errors are the action's
    /// errors, and `expected_data` is the response's `data`.
    const GRAPHQL: bool = false;

    fn common(&self) -> &Common;

    /// What the result must match; `null` when it is not checked.
    fn expected_data(&self) -> &Value;

    /// A substring of the error the action must fail with.
    fn expected_error(&self) -> Option<&str>;

    /// The stable code the error matching `expected_error` must carry: a
    /// GraphQL error's `extensions.code`, or the code a failed op carried.
    /// Checked on the clients that report codes, in-process and rust-http;
    /// cli and go-http print Go's text only.
    fn expected_error_code(&self) -> Option<&str> {
        None
    }

    /// The whole `extensions` object the error matching `expected_error`
    /// must carry.
    fn expected_error_extensions(&self) -> &Value {
        &Value::Null
    }

    /// The response's `extensions` when the action checks them.
    fn expected_extensions(&self) -> &Value {
        &Value::Null
    }

    /// The op once its captures are resolved, before it runs.
    fn resolved(self) -> Self {
        self
    }

    /// The commit outcome the failure must carry (`aborted`, `indeterminate`).
    fn expected_commit_outcome(&self) -> Option<&str> {
        None
    }

    /// The CLI exit status the failure must have; checked only under the CLI.
    fn expected_exit_code(&self) -> Option<i32> {
        None
    }

    fn run(&self, _state: &State) -> crate::Result<Value> {
        Err(Failure::unsupported(Self::name()))
    }

    /// Runs an op that changes the state itself (starts or stops a node);
    /// every other op only reads it.
    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        self.run(state)
    }
}
