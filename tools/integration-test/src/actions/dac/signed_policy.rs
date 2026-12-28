use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use db::access::dac::revision::{sign_genesis, sign_revision, SignedRevision, DEFAULT_NONCE};
use db::access::signed::Signer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `dac.signedPolicy` op: the acting identity signs a policy revision on
/// the client (a genesis, or with `policyID` and `follows` a later revision)
/// and submits the signed record; or it submits `record`, one signed before.
/// The answer is the stored revision with `"Record"`, the hex it submitted,
/// so a later action can submit the same record to another node. With
/// `oneStep` the CLI runs `policy create --sign`, which prints no record, and
/// no client answers one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedDACPolicy {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub policy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(rename = "policyID", default, skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Text>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_step: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl SignedDACPolicy {
    /// The record to submit, as hex: the one named, or one the acting
    /// identity signs now.
    fn record_hex(&self, identity: Option<u64>) -> crate::Result<String> {
        if let Some(record) = &self.record {
            return Ok(record.as_str().to_owned());
        }
        let seed = identity
            .ok_or_else(|| Failure::operation("signing a policy needs an identity".to_owned()))?;
        let signer = Signer::from_identity(&crate::scenario::identity::identity(seed))
            .ok_or_else(|| Failure::operation("the identity cannot sign".to_owned()))?;
        let signed: SignedRevision = match (&self.policy_id, &self.follows) {
            (Some(policy_id), Some(follows)) => {
                let follows = follows
                    .as_str()
                    .parse()
                    .map_err(|e| Failure::operation(format!("--follows: {e}")))?;
                sign_revision(&signer, policy_id.as_str(), follows, &self.policy)
            }
            _ => sign_genesis(
                &signer,
                self.nonce.as_deref().unwrap_or(DEFAULT_NONCE),
                &self.policy,
            ),
        }
        .map_err(|e| Failure::operation(e.to_string()))?;
        Ok(hex::encode(signed.record))
    }
}

fn stored(info: acp::PolicyRevisionInfo, record: Option<String>) -> Value {
    let mut value = serde_json::to_value(info).unwrap_or(Value::Null);
    if let Some(record) = record {
        value["Record"] = json!(record);
    }
    value
}

impl Op for SignedDACPolicy {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        let record = self.record_hex(identity)?;
        let bytes = hex::decode(&record).map_err(|e| Failure::operation(e.to_string()))?;
        let node = self.common.node();
        state
            .block_on(
                state
                    .scope_on(node, None, identity, None)
                    .scoped(&*state.node_on(node)?)
                    .add_signed_dac_policy(&bytes),
            )
            .map(|info| stored(info, (!self.one_step).then_some(record)))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for SignedDACPolicy {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for SignedDACPolicy {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let record = action.record_hex(identity)?;
            let sent = record.clone();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.acp_add_signed_policy(&sent).await
                })?
                .map(|info| stored(info, (!action.one_step).then_some(record)))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for SignedDACPolicy {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let node = action.common.node();
            let run = |args: &[&str]| {
                state
                    .defra_client_as_harness(node, None, identity, args)
                    .map_err(Failure::operation)
            };
            let parse = |printed: Value, record: Option<String>| {
                serde_json::from_value(printed)
                    .map(|info| stored(info, record))
                    .map_err(|e| Failure::operation(format!("the CLI printed no revision: {e}")))
            };
            if let Some(record) = &action.record {
                let record = record.as_str().to_owned();
                return parse(
                    run(&["acp", "document", "policy", "submit", &record])?,
                    Some(record),
                );
            }
            let nonce = action.nonce.clone();
            if action.one_step {
                let mut args = vec!["acp", "document", "policy", "create", "--sign"];
                if let Some(nonce) = &nonce {
                    args.extend(["--nonce", nonce.as_str()]);
                }
                args.push(action.policy.as_str());
                return parse(run(&args)?, None);
            }
            let mut args = vec!["acp", "document", "policy", "sign"];
            let (policy_id, follows) = (
                action.policy_id.as_ref().map(|t| t.as_str().to_owned()),
                action.follows.as_ref().map(|t| t.as_str().to_owned()),
            );
            if let (Some(policy_id), Some(follows)) = (&policy_id, &follows) {
                args.extend([
                    "--policyID",
                    policy_id.as_str(),
                    "--follows",
                    follows.as_str(),
                ]);
            } else if let Some(nonce) = &nonce {
                args.extend(["--nonce", nonce.as_str()]);
            }
            args.push(action.policy.as_str());
            let signed = run(&args)?;
            let record = signed
                .get("Record")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    Failure::operation(format!("the CLI printed no Record: {signed}"))
                })?;
            parse(
                run(&["acp", "document", "policy", "submit", &record])?,
                Some(record),
            )
        });
    }
}
