use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::poll::{self, Seen};
use crate::actions::wait::listed_actions;
use crate::scenario::{Common, Op, Text};
use crate::test_case::State;

/// `REFRESH_DATASTORE`, the action every view build is listed as.
const REFRESH_DATASTORE: u64 = 2;

/// The state a view's build or switch is waited for, as `ListActions` shows
/// it (`defra.view.status.build_action`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewBuildStatus {
    /// Running: `Status` 1.
    #[default]
    InProgress,
    /// Failed: `Status` 2.
    Errored,
    /// No longer listed: completed, abandoned or replaced. It also holds
    /// before a build is staged, so it waits on something only after a
    /// trigger that has staged or finished its build by the time it returns:
    /// `AddView` (staged in its commit), or a local `RefreshViews` or
    /// activation, which return once the build completes or the switch is
    /// staged. After a switch a push, a pull or a received definition starts,
    /// wait with [`super::ExpectViewStatus::serving`] instead.
    NotListed,
}

/// Waits until the node's action list shows the view's build, or switch, in
/// `status`. `collectionID` is the view's collection ID; `subject`, when set,
/// the view CID of the definition the build is of. `reason` is a substring
/// the build's `Reason` must hold and `pending` its `Pending`, each checked
/// only when set. Answers the matching action, or `{}` for `notListed`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForViewBuild {
    #[serde(rename = "collectionID")]
    pub collection_id: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Text>,
    #[serde(default)]
    pub status: ViewBuildStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitForViewBuild {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        poll::until(
            &format!("view build {:?}", self.status),
            poll::timeout(self.timeout_millis),
            || {
                let actions = listed_actions(state, self.common.node())?;
                Ok(match self.reached(&actions) {
                    Some(found) => Seen::Reached(found),
                    None => Seen::Not(actions.to_string()),
                })
            },
        )
    }
}

impl WaitForViewBuild {
    /// What the step answers once action list `actions` shows the build in
    /// the state it waits for, `None` before.
    pub fn reached(&self, actions: &Value) -> Option<Value> {
        let mut builds = actions
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| self.is_build(action));
        match self.status {
            ViewBuildStatus::NotListed => match builds.next() {
                Some(_) => None,
                None => Some(json!({})),
            },
            ViewBuildStatus::InProgress => builds.find(|a| self.holds(a, 1)).cloned(),
            ViewBuildStatus::Errored => builds.find(|a| self.holds(a, 2)).cloned(),
        }
    }

    fn is_build(&self, action: &Value) -> bool {
        action["Action"] == json!(REFRESH_DATASTORE)
            && action["CollectionID"] == json!(self.collection_id.as_str())
            && self
                .subject
                .as_ref()
                .is_none_or(|subject| action["Subject"] == json!(subject.as_str()))
    }

    fn holds(&self, action: &Value, status: u64) -> bool {
        action["Status"] == json!(status)
            && self.reason.as_ref().is_none_or(|reason| {
                action["Reason"]
                    .as_str()
                    .is_some_and(|text| text.contains(reason.as_str()))
            })
            && self
                .pending
                .is_none_or(|pending| action["Pending"] == json!(pending))
    }
}

impl Action for WaitForViewBuild {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
