use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Lists node `node`'s views (`defra.view.status.listing`) through the
/// test's client, as `identity` when set: every view with an active version,
/// or only the view `name` names. Answers `{"views": [...]}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListViews {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ListViews {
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
        listed_views(state, self.common.node(), identity, self.name.as_deref())
            .map(|views| json!({ "views": views }))
    }
}

impl Action for ListViews {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Node `node`'s view listing through the test's client, as `identity`,
/// for every view or only the view `name` names. The listing is Rust's own,
/// so a Go node has none.
pub(crate) fn listed_views(
    state: &State,
    node: &str,
    identity: Option<u64>,
    name: Option<&str>,
) -> crate::Result<Value> {
    match state.client_type() {
        ClientType::InProcess => {
            let listed = state
                .block_on(
                    state
                        .scope_as(None, identity)
                        .scoped(&*state.node_on(node)?)
                        .list_views(name),
                )
                .map_err(|e| Failure::operation(e.to_string()))?;
            serde_json::to_value(listed).map_err(|e| Failure::operation(e.to_string()))
        }
        ClientType::Cli => {
            let mut args = vec!["view", "list"];
            if let Some(name) = name {
                args.extend(["--name", name]);
            }
            state
                .defra_client_as_harness(node, None, identity, &args)
                .map_err(Failure::operation)
        }
        ClientType::RustHttp => {
            let name = name.map(str::to_owned);
            state
                .http_as(node, identity, |client| async move {
                    client.view_list(name.as_deref()).await
                })?
                .map(|listed| json!(listed))
                .map_err(|e| Failure::operation(e.to_string()))
        }
        ClientType::GoHttp => Err(Failure::unsupported(
            "the view listing (defra.view.status.listing) on a Go node".into(),
        )),
    }
}
