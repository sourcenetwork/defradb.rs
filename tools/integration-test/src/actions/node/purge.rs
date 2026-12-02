use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `database.purge` op, Go's `Purge`: every collection deleted at once.
/// `DB::purge_as` in process, `POST /api/v0/purge` over HTTP, and
/// `client purge --force` through the CLI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeDatabase {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PurgeDatabase {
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
        let Some(node) = state.node(self.common.node())?.node.clone() else {
            return Err(Failure::unsupported(
                "purge on a node without its core: run it over HTTP or the CLI",
            ));
        };
        state
            .block_on(node.database().purge_as(&state.context(None)))
            .map(|()| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl HttpRun for PurgeDatabase {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.common.plain(Self::name())?;
            state
                .http_as(action.common.node(), None, |client| async move {
                    client.purge().await
                })?
                .map(|_| json!({}))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for PurgeDatabase {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.common.plain(Self::name())?;
            state
                .defra_client_as(action.common.node(), None, None, &["purge", "--force"])
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}

impl Action for PurgeDatabase {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
