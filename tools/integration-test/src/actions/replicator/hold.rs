use std::time::Duration;

use crate::actions::{Actions, DeleteReplicator};
use crate::replicator_gate::TestReplicatorGate;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_node::ReplicatorChange;
use futures::future::{select, Either};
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
    /// Exported as the scenario steps the actions are, so a generated test
    /// reads them back as the same actions.
    #[serde(with = "steps")]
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

/// `WhileReplicatorChangeHeld::actions` as scenario steps.
mod steps {
    use crate::actions::Actions;
    use crate::export::{action_from_wire, WireStep};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(actions: &[Actions], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let steps: Vec<WireStep> = actions.iter().flat_map(Actions::wires).collect();
        steps.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Actions>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<WireStep>::deserialize(deserializer)?
            .iter()
            .map(|step| action_from_wire(step).map_err(serde::de::Error::custom))
            .collect()
    }
}

/// Starts `removal` on an in-process node with its gate armed, stops waiting
/// for it once its durable write reached the gate, then releases the gate and
/// waits for the abandoned removal's live apply to finish on its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonReplicatorRemoval {
    pub removal: DeleteReplicator,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AbandonReplicatorRemoval {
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
        let handle = state.node(self.common.node())?;
        let node = handle.embedded().ok_or_else(|| {
            Failure::unsupported(
                "abandoning a removal mid-call needs the in-process client".to_owned(),
            )
        })?;
        let p2p = node
            .p2p()
            .ok_or_else(|| Failure::operation("node has no P2P".into()))?;
        let gate = gate(state, &self.common)?;
        let release = ReleaseOnDrop(Arc::clone(&gate));
        gate.arm(ReplicatorChange::Remove);
        self.removal.common.plain(Self::name())?;
        let id = self.removal.peer_id(state)?;
        let collections = self.removal.collections();
        let mut completed = node
            .event_bus()
            .subscribe(&[events::EventName::ReplicatorCompleted]);
        let removal = Box::pin(p2p.remove_replicator(collections, Some(&id)));
        let entered = Box::pin(gate.entered.wait());
        match state.block_on(workers::timeout(ENTER_WAIT, select(removal, entered))) {
            Ok(Either::Right((_, removal))) => drop(removal),
            Ok(Either::Left(_)) => {
                return Err(Failure::operation(
                    "the removal finished without reaching the gate".to_owned(),
                ))
            }
            Err(_) => {
                return Err(Failure::operation(format!(
                    "the removal did not reach the gate within {ENTER_WAIT:?}"
                )))
            }
        }
        drop(release);
        if state
            .block_on(workers::timeout(ENTER_WAIT, gate.applied.wait()))
            .is_err()
        {
            return Err(Failure::operation(format!(
                "the abandoned removal was not applied live within {ENTER_WAIT:?}"
            )));
        }
        let success = state
            .block_on(workers::timeout(ENTER_WAIT, async {
                while let Some(event) = completed.recv().await {
                    if matches!(event.data, events::MessageData::ReplicatorCompleted) {
                        return true;
                    }
                }
                false
            }))
            .map_err(|_| {
                Failure::operation("the abandoned removal published no completion".into())
            })?;
        if !success {
            return Err(Failure::operation(
                "the removal did not publish its success signal".into(),
            ));
        }
        while let Ok(event) = completed.try_recv() {
            if matches!(event.data, events::MessageData::ReplicatorCompleted) {
                return Err(Failure::operation(
                    "the removal published more than one completion".into(),
                ));
            }
        }
        Ok(json!({}))
    }
}

impl Action for AbandonReplicatorRemoval {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
