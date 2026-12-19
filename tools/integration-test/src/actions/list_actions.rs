use crate::action_gate::ListActionsRead;
use crate::actions::shared::ExpectedAction;
use crate::actions::Actions;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Lists the queued collection actions, or starts listening for their events, or waits for the list to fill.
///
/// `listen` is Go's `action.events.start`: it records the node's action
/// events, which `Wait { expectedAction }` then reads. `expectedAction` is
/// Go's `action.listAfterEventAsync`. It arms the gate before the operation
/// and its listing run concurrently. The listing opens the gate after reading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListActions {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "expectedAction")]
    pub after_action: Option<ExpectedAction>,
    /// Client steps run in order after reading the running action but
    /// before it can finish, for example deleting it and listing again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before_release: Vec<Actions>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ListActions {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let identity = self.common.client_identity(Self::name())?;
        if let Some(staged) = self.staged(state) {
            return staged;
        }
        self.list(state, || {
            state
                .block_on(
                    state
                        .scope_as(None, identity)
                        .scoped(&*state.node_on(self.common.node())?)
                        .list_actions(),
                )
                .map(|actions| json!({ "actions": actions }))
                .map_err(|e| Failure::operation(e.to_string()))
        })
    }
}

impl ListActions {
    fn staged(&self, state: &State) -> Option<crate::Result<Value>> {
        if self.listen {
            return Some(self.listen(state).map(|()| json!({})));
        }
        self.after_action.as_ref().map(|expected| {
            state
                .node(self.common.node())?
                .spec
                .action_gate
                .as_ref()
                .ok_or_else(|| Failure::operation("the node has no action gate".into()))?
                .arm(expected)?;
            Ok(json!({}))
        })
    }

    fn list<F>(&self, state: &State, read: F) -> Result<Value, Failure>
    where
        F: ListActionsRead,
    {
        let node = state.node(self.common.node())?;
        match &node.spec.action_gate {
            Some(gate) if self.before_release.is_empty() => gate.list(false, read),
            Some(gate) => gate.list(true, || {
                let listed = read()?;
                let mut child = state.clone();
                for step in &self.before_release {
                    step.for_client(state.client_type()).execute(&mut child);
                }
                Ok(listed)
            }),
            None if !self.before_release.is_empty() => {
                Err(Failure::operation("the node has no action gate".into()))
            }
            None => read(),
        }
    }

    /// Go's `action.events.start`: record the node's action events from now.
    fn listen(&self, state: &State) -> crate::Result<()> {
        state
            .node(self.common.node())?
            .listen_actions_harness()
            .map(drop)
            .map_err(Failure::unsupported)
    }
}

impl HttpRun for ListActions {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            if let Some(staged) = action.staged(state) {
                return staged;
            }
            action.list(state, || {
                state
                    .http_as(action.common.node(), identity, |client| async move {
                        client.action_list().await
                    })?
                    .map(|actions| json!({ "actions": actions }))
                    .map_err(|e| Failure::operation(e.to_string()))
            })
        });
    }
}

impl CliRun for ListActions {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            if let Some(staged) = action.staged(state) {
                return staged;
            }
            action.list(state, || {
                state
                    .defra_client_as_harness(
                        action.common.node(),
                        None,
                        identity,
                        &["action", "list"],
                    )
                    .map(|actions| json!({ "actions": actions }))
                    .map_err(Failure::operation)
            })
        });
    }
}

impl Action for ListActions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
