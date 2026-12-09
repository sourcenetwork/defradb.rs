use std::time::Duration;

use crate::actions::Actions;
use crate::replicator_gate::TestReplicatorGate;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_node::ReplicatorChange;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use testo::prelude::*;

/// How long the held change may take to reach the gate.
const ENTER_WAIT: Duration = Duration::from_secs(10);

/// The replicator change a gate holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HeldChange {
    #[default]
    Add,
    Remove,
}

impl From<HeldChange> for ReplicatorChange {
    fn from(change: HeldChange) -> Self {
        match change {
            HeldChange::Add => ReplicatorChange::Add,
            HeldChange::Remove => ReplicatorChange::Remove,
        }
    }
}

fn gate(state: &State, common: &Common) -> Result<Arc<TestReplicatorGate>, Failure> {
    state
        .node(common.node())?
        .spec
        .replicator_gate
        .clone()
        .ok_or_else(|| Failure::operation("the node has no replicator gate".to_owned()))
}

/// Holds the node's next replicator change of this kind between its durable
/// write and its live apply, until a `WhileReplicatorChangeHeld` releases it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldReplicatorChange {
    pub change: HeldChange,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for HoldReplicatorChange {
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
        gate(state, &self.common)?.arm(self.change.into());
        Ok(json!({}))
    }
}

impl Action for HoldReplicatorChange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Waits until the held change reached the node's gate, runs `actions` in
/// order while it stays there, then releases it. Run it beside the held change
/// in a `Parallel`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhileReplicatorChangeHeld {
    pub actions: Vec<Actions>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

/// Releases the held change however the actions end, so it never waits on a
/// failed scenario.
struct ReleaseOnDrop(Arc<TestReplicatorGate>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Op for WhileReplicatorChangeHeld {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }
}

impl Action for WhileReplicatorChangeHeld {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let release = gate(state, &self.common).map(ReleaseOnDrop);
        let header = Self {
            actions: Vec::new(),
            expected_data: self.expected_data.clone(),
            expected_error: self.expected_error.clone(),
            common: self.common.clone(),
        };
        crate::scenario::execute_mut(&header, state, |header: &Self, state: &mut State| {
            header.common.plain(Self::name())?;
            let release = release?;
            if state
                .block_on(workers::timeout(ENTER_WAIT, release.0.entered.wait()))
                .is_err()
            {
                return Err(Failure::operation(format!(
                    "no held replicator change reached the gate within {ENTER_WAIT:?}"
                )));
            }
            for action in &self.actions {
                action.execute(state);
            }
            Ok(json!({}))
        });
    }
}
