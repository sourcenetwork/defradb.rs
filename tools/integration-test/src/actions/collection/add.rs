use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use testo::prelude::*;

/// Adds the collections declared in `sdl`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCollection {
    pub sdl: Text,
    /// The transaction to add them in, by the order it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    /// The collection versions the request must return.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_results: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The stable code the refusal must carry; only a Rust node sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error_code: Option<String>,
    /// Index every field once the SDL's captures are resolved, for the
    /// secondary-index multiplier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub index_every_field: bool,
    /// Keep a collection that exists with the same definition, a Rust-only
    /// option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_missing: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AddCollection {
    fn common(&self) -> &Common {
        &self.common
    }

    /// Go's `ExpectedResults` are checked against the returned collections.
    fn expected_data(&self) -> &Value {
        match self.expected_data.is_null() {
            true => &self.expected_results,
            false => &self.expected_data,
        }
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn expected_error_code(&self) -> Option<&str> {
        self.expected_error_code.as_deref()
    }

    fn resolved(self) -> Self {
        match self.index_every_field {
            true => crate::multiplier::secondary_index::with_indexes(&self),
            false => self,
        }
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let identity = self.common.client_identity(Self::name())?;
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as_on(self.common.node(), self.txn, identity),
        );
        let sdl = self.sdl.as_str();
        state
            .block_on(async {
                let scope = scope.on(&node);
                match self.if_missing {
                    true => scope.add_collection_if_missing(sdl).await,
                    false => scope.add_collection(sdl).await,
                }
            })
            .map(|collections| json!({ "collections": collections }))
            .map_err(|e| Failure::operation(e.to_string()).with_code(e.code()))
    }
}

impl AddCollection {
    /// The collections an HTTP or CLI add printed, as the in-process add
    /// returns them, when the action checks them.
    fn printed(&self, output: Value) -> Result<Value, Failure> {
        if self.expected_results.is_null() {
            return Ok(json!({}));
        }
        let collections: Vec<schema::CollectionVersion> = serde_json::from_value(output)
            .map_err(|e| Failure::operation(format!("collection add output: {e}")))?;
        Ok(json!({ "collections": collections }))
    }

    /// Fails on the Rust-only directives and options a Go node does not know.
    fn check_go(&self, state: &State) -> Result<(), Failure> {
        let go = state.node(self.common.node())?.is_go();
        if go && self.if_missing {
            return Err(Failure::unsupported(format!(
                "{} argument ifMissing on a Go node",
                Self::name()
            )));
        }
        match go && self.sdl.as_str().contains("@chunk") {
            true => Err(Failure::unsupported(format!(
                "{} directive @chunk on a Go node",
                Self::name()
            ))),
            false => Ok(()),
        }
    }
}

impl Action for AddCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for AddCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            action.check_go(state)?;
            let sdl = action.sdl.as_str().to_owned();
            let txn = state.txn_id(action.txn);
            let if_missing = action.if_missing;
            state
                .http_as(action.common.node(), identity, |client| async move {
                    match if_missing {
                        true => client.schema_add_if_missing(&sdl, txn.as_deref()).await,
                        false => client.schema_add(&sdl, txn.as_deref()).await,
                    }
                })?
                .map_err(|e| Failure::operation(e.to_string()).with_code(e.code()))
                .and_then(|output| action.printed(output))
        });
    }
}

impl CliRun for AddCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let mut args = vec!["collection", "add", action.sdl.as_str()];
            if action.if_missing {
                args.push("--if-missing");
            }
            state
                .defra_client_as(action.common.node(), action.txn, identity, &args)
                .map_err(Failure::operation)
                .and_then(|output| action.printed(output))
        });
    }
}
