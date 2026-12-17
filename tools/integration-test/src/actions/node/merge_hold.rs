//! Actions on a node started with `holdMerges`: wait until a replicated
//! merge is held, check that a stop ended the held ones before the database
//! closed, and issue their verdict.

use std::sync::Arc;
use std::time::Duration;

use crate::merge_hold::MergeHold;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use db::merge::governance::MergeVerdict;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// How long a replicated merge may take to reach the hold.
const HELD_WITHIN: Duration = Duration::from_secs(30);

fn hold(state: &State, node: &str) -> Result<Arc<MergeHold>, Failure> {
    state
        .merge_hold(node)
        .ok_or_else(|| Failure::operation(format!("node {node} was not started with holdMerges")))
}

/// Waits until a replicated merge waits in the node's merge hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitMergeHeld {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitMergeHeld {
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
        let hold = hold(state, self.common.node())?;
        state
            .block_on(workers::timeout(HELD_WITHIN, hold.held.wait()))
            .map_err(|_| Failure::operation("no replicated merge reached the hold".to_owned()))?;
        Ok(json!({}))
    }
}

impl Action for WaitMergeHeld {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Checks, once the node stopped, that every merge its hold held ended
/// while its database was still open: none ran on into the close.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectHeldMergesEnded {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectHeldMergesEnded {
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
        let hold = hold(state, self.common.node())?;
        if !hold.ended_open.is_set() || hold.ended_closing.is_set() {
            return Err(Failure::operation(format!(
                "a held merge ran on into the database's close (ended before it: {}, ended in \
                 it: {})",
                hold.ended_open.is_set(),
                hold.ended_closing.is_set()
            )));
        }
        Ok(json!({}))
    }
}

impl Action for ExpectHeldMergesEnded {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Gives every held and later merge its final verdict (accept by default).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseMerges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject_with: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReleaseMerges {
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
        let verdict = match &self.reject_with {
            Some(reason) => MergeVerdict::reject(reason.clone()),
            None => MergeVerdict::Accept,
        };
        hold(state, self.common.node())?.release(verdict)?;
        Ok(json!({}))
    }
}

impl Action for ReleaseMerges {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
