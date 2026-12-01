use crate::client_type::ClientType;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// Every way the target actor holds each node permission, as
/// `[{"permission": …, "via": {"kind": …}}]`: `explain_nac_subject` in
/// process and `GET /acp/node/explain` over HTTP. Go's parity pin has no
/// explain route and `defra client` no explain command, so go-http and the
/// CLI do not run it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainNACSubject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_identity_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl ExplainNACSubject {
    fn target(&self, state: &State) -> Result<String, Failure> {
        super::target_actor(
            Self::name(),
            self.target_actor.as_deref(),
            self.target_identity_seed,
            None,
            state,
        )
    }
}

impl Op for ExplainNACSubject {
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
        let identity = self.common.client_identity(Self::name())?;
        let target = self.target(state)?;
        let provenance = state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&*state.node_on(self.common.node())?)
                    .explain_nac_subject(&target),
            )
            .map_err(|e| Failure::operation(e.to_string()))?;
        serde_json::to_value(provenance).map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for ExplainNACSubject {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for ExplainNACSubject {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            if state.client_type() == ClientType::GoHttp {
                return Err(Failure::unsupported(
                    "NAC explain under GoHttp: Go's parity pin has no explain route",
                ));
            }
            let identity = action.common.client_identity(Self::name())?;
            let target = action.target(state)?;
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.nac_explain(&target).await
                })?
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for ExplainNACSubject {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |_, _| {
            Err(Failure::unsupported(
                "NAC explain through the CLI: `defra client` has no explain command",
            ))
        });
    }
}
