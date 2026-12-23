use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::listing::listed_views;
use super::poll::{self, Seen};
use crate::scenario::{m, match_expected, Bindings, Common, Failure, Op, Options};
use crate::test_case::State;

/// The fields of a view listing entry's `Status`
/// (`defra.view.status.listing.fields`).
pub mod field {
    pub const SERVING_DEFINITION: &str = "ServingDefinition";
    pub const TRUNCATED: &str = "Truncated";
    pub const SYNC: &str = "Sync";
    pub const MAINTENANCE_OWED: &str = "MaintenanceOwed";
    pub const SPLIT_GROUPS: &str = "SplitGroups";
    pub const STAGED: &str = "Staged";
}

/// Waits until the view listing's entry for `view` (`defra.view.status.listing`)
/// has every `Status` field `status` names matching its expectation, and,
/// when set, its `Execution` matching `execution`. Fields `status` leaves out
/// are not checked, so a field added to the listing changes no step. With
/// `absent`, waits instead until the listing refuses the name with
/// `view '<name>' does not exist`. Answers the entry, for captures.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectViewStatus {
    pub view: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub status: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub execution: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectViewStatus {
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
            &format!("view {} status", self.view),
            poll::timeout(self.timeout_millis),
            || self.seen(listing_entry(state, self.common.node(), &self.view)),
        )
    }
}

impl ExpectViewStatus {
    /// Waits until `view`'s queries return the output of `definition`, a
    /// view CID or a matcher, and no build of it runs or failed: its
    /// `ServingDefinition` matches and its `Execution` is `Status` 3. A build
    /// that completed already passes at once; one not started yet passes only
    /// once it completes, so it follows an asynchronous trigger (a switch a
    /// push, a pull or a received definition starts) where
    /// [`super::ViewBuildStatus::NotListed`] could pass before anything ran.
    pub fn serving(view: &str, definition: Value) -> Self {
        Self {
            view: view.to_owned(),
            status: BTreeMap::from([(field::SERVING_DEFINITION.to_owned(), definition)]),
            execution: m::object(json!({"Status": 3})),
            ..Default::default()
        }
    }

    /// This wait also requiring `Staged` to be `staged`.
    #[must_use]
    pub fn with_staged(mut self, staged: u64) -> Self {
        self.status.insert(field::STAGED.to_owned(), json!(staged));
        self
    }

    /// This wait also requiring `Truncated` to be `truncated`.
    #[must_use]
    pub fn with_truncated(mut self, truncated: bool) -> Self {
        self.status
            .insert(field::TRUNCATED.to_owned(), json!(truncated));
        self
    }

    fn seen(&self, read: crate::Result<Value>) -> crate::Result<Seen> {
        let missing = format!("view '{}' does not exist", self.view);
        match (self.absent, read) {
            (true, Err(failure)) if failure.to_string().contains(&missing) => {
                Ok(Seen::Reached(Value::Null))
            }
            (true, Ok(entry)) => Ok(Seen::Not(entry.to_string())),
            (_, Err(failure)) => Err(failure),
            (false, Ok(entry)) => match self.matches(&entry, &mut Bindings::default())? {
                true => Ok(Seen::Reached(entry)),
                false => Ok(Seen::Not(entry.to_string())),
            },
        }
    }

    /// Whether listing entry `entry` holds what this step expects.
    pub fn matches(&self, entry: &Value, bindings: &mut Bindings) -> crate::Result<bool> {
        for (name, expected) in &self.status {
            let Some(actual) = entry.get("Status").and_then(|status| status.get(name)) else {
                return Ok(false);
            };
            if !match_expected(expected, actual, Options::default(), bindings)? {
                return Ok(false);
            }
        }
        match self.execution.is_null() {
            true => Ok(true),
            false => match_expected(
                &self.execution,
                entry.get("Execution").unwrap_or(&Value::Null),
                Options::default(),
                bindings,
            ),
        }
    }
}

/// Node `node`'s view listing entry for `view`, through the test's client.
fn listing_entry(state: &State, node: &str, view: &str) -> crate::Result<Value> {
    let listed = listed_views(state, node, None, Some(view))?;
    match listed.as_array().map(Vec::as_slice) {
        Some([entry]) => Ok(entry.clone()),
        _ => Err(Failure::operation(format!(
            "the view listing of {view} holds one entry; got {listed}"
        ))),
    }
}

impl Action for ExpectViewStatus {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
