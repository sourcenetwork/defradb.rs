use crate::client_type::ClientType;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `node.startNAC` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    #[serde(rename = "enableNAC")]
    pub enable_nac: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_signing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_identity_seed: Option<u64>,
    /// The query runner's identity when a request carries none, as
    /// `defradb start --identity` sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_identity_seed: Option<u64>,
    /// The running nodes whose addresses the node dials at start, as its
    /// bootstrap peers (`net.peers`): a Rust node under every client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bootstrap: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for Start {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> Result<Value, Failure> {
        if self.default_identity_seed.is_some() && state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} argument defaultIdentitySeed under {:?}",
                Self::name(),
                state.client_type()
            )));
        }
        let owner = self.common.client_identity(Self::name())?;
        let (node_identity, default_identity, signing) = (
            self.node_identity_seed,
            self.default_identity_seed,
            self.enable_signing,
        );
        let targets: Vec<&str> = self.bootstrap.iter().map(String::as_str).collect();
        let bootstrap = crate::actions::peer::support::addresses_of(state, &targets)?;
        state.start_node_with_nac(self.common.node(), self.enable_nac, owner, |spec| {
            if let Some(seed) = node_identity {
                spec.node_identity = Some(seed);
            }
            spec.default_identity = default_identity;
            if !bootstrap.is_empty() {
                spec.bootstrap_peers = bootstrap;
            }
            match signing {
                Some(true) => spec.signing = Some(spec.signing.unwrap_or_default()),
                Some(false) => spec.signing = None,
                None => {}
            }
        })?;
        Ok(json!({}))
    }
}

impl Action for Start {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
