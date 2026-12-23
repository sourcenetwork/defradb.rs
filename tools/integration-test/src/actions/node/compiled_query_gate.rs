//! Actions on a node started with `compiledQueryGate`: wait until a
//! compiled-query round is held at the gate, and check that it ran once the
//! node's stop returned.
//!
//! The gate is opened by the stop waiting for the round, not by an action: a
//! round a scenario released itself would prove nothing about what the stop
//! waits for.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::compiled_query_gate::TestCompiledQueryGate;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How long a round may take to reach the gate.
const HELD_WITHIN: Duration = Duration::from_secs(30);

fn gate(state: &State, node: &str) -> Result<Arc<TestCompiledQueryGate>, Failure> {
    state.query_gate(node).ok_or_else(|| {
        Failure::operation(format!(
            "node {node} was not started with compiledQueryGate"
        ))
    })
}

/// Waits until a compiled-query round waits at the node's gate, holding the
/// compiled-query runtime and its cache directory's lock.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitCompiledQueryHeld {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitCompiledQueryHeld {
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
        let gate = gate(state, self.common.node())?;
        match state.block_on(workers::timeout(HELD_WITHIN, async {
            gate.held.wait().await;
        })) {
            // `ran` is set only once the round's jobs have run, never at `enter`: a round held at
            // the gate has not run, so a gate that reported `ran` here would accept a stop that
            // returned before the round did.
            Ok(()) if gate.ran() => Err(Failure::operation(
                "a compiled-query round reached the gate already reporting it ran: `ran` must \
                 come after the round's jobs, not with the wait"
                    .to_owned(),
            )),
            Ok(()) => Ok(json!({})),
            Err(error) => Err(Failure::operation(format!(
                "no compiled-query round reached the gate within {HELD_WITHIN:?}: {error}"
            ))),
        }
    }
}

impl Action for WaitCompiledQueryHeld {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Checks, once the node stopped, that the round the gate held ran: the stop
/// waited for the blocking thread it ran on, so it let go before the node
/// shutdown returned.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectHeldCompiledQueryRan {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectHeldCompiledQueryRan {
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
        let gate = gate(state, self.common.node())?;
        // `let_go` is what proves the stop itself released the round: a gate that timed out
        // instead also runs the round, so `ran` alone would accept a stop that never waited.
        if !gate.held.is_set() || !gate.let_go() || !gate.ran() {
            return Err(Failure::operation(format!(
                "a round held at the compiled-query gate did not run before the node's shutdown \
                 returned (reached the gate: {}, let go: {}, ran: {})",
                gate.held.is_set(),
                gate.let_go(),
                gate.ran()
            )));
        }
        Ok(json!({}))
    }
}

impl Action for ExpectHeldCompiledQueryRan {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
