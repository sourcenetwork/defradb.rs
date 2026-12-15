use super::files::{inspect_file, summary};
use crate::clients::{defradb_offline, CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// The `backup.inspect` op: `defradb backup inspect` of a backup the test
/// wrote, with no node, answered with what it holds (see
/// `files::summary`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectBackup {
    /// The backup by the name it was kept under; the default one when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for InspectBackup {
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
        inspect_file(&state.backups.path(&self.file, false)?)
    }
}

impl Action for InspectBackup {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Inspecting reads a file on the test's own host, whichever client reaches
/// the node.
impl HttpRun for InspectBackup {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl CliRun for InspectBackup {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let path = state.backups.path(&action.file, false)?;
            let file = path.to_string_lossy();
            let printed = defradb_offline(&["backup", "inspect", file.as_ref()])
                .map_err(Failure::operation)?;
            summary(printed.as_str().unwrap_or_default())
        });
    }
}
