use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `view.add` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddView {
    pub query: Text,
    pub sdl: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(rename = "transformCID")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform_cid: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AddView {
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
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(self.txn, identity),
        );
        let transform = self.transform_cid.as_ref().map(Text::as_str);
        state
            .block_on(async {
                scope
                    .on(&node)
                    .add_view(self.query.as_str(), self.sdl.as_str(), transform)
                    .await
            })
            .map(|_| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for AddView {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl AddView {
    /// The SDL as the node reads it: a Go node gets Go's spelling of the view
    /// settings, and fails on the Rust-only directives and settings it does
    /// not know.
    fn sdl_on(&self, state: &State) -> crate::Result<String> {
        let sdl = self.sdl.as_str();
        if !state.node(self.common.node())?.is_go() {
            return Ok(sdl.to_owned());
        }
        if let Some(directive) = crate::actions::shared::rust_only_directive(sdl) {
            return Err(Failure::unsupported(format!(
                "{} directive {directive} on a Go node",
                Self::name()
            )));
        }
        crate::actions::shared::sdl_for_go(sdl)
            .map_err(|e| Failure::unsupported(format!("{} {e} on a Go node", Self::name())))
    }
}

impl HttpRun for AddView {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let (query, sdl) = (action.query.as_str().to_owned(), action.sdl_on(state)?);
            let transform = action
                .transform_cid
                .as_ref()
                .map(|cid| cid.as_str().to_owned());
            let txn = state.txn_id(action.txn);
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .view_add(txn.as_deref(), &query, &sdl, transform.as_deref())
                        .await
                })?
                .map(|_| json!({}))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for AddView {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let mut args = vec![
                "view",
                "add",
                "--query",
                action.query.as_str(),
                "--sdl",
                action.sdl.as_str(),
            ];
            if let Some(cid) = &action.transform_cid {
                args.extend(["--lens-cid", cid.as_str()]);
            }
            state
                .defra_client_as_harness(action.common.node(), action.txn, identity, &args)
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}
