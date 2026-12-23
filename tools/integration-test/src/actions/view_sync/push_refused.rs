use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::refusal::ViewPushRefusal;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Waits until the node's direct push of a version of `view` to node
/// `receiver` was refused with `reason`, and the node's counter
/// `defradb.view.push.refused` for `view` and `reason` reads `count`
/// (`defra.view.sync.push.refusal`). The node's sync status lists the
/// refusals its pushes got; it is read until the count is reached, within
/// `timeoutMillis`, and a count past it fails at once. A `count` of 0 is
/// reached only once the node's pushes have settled: nothing waits for the
/// sender or is being pushed, so a refusal still on its way cannot be
/// missed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectViewPushRefused {
    pub view: String,
    pub receiver: String,
    pub reason: ViewPushRefusal,
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectViewPushRefused {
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
        let peer = state
            .node(&self.receiver)?
            .peer_info()?
            .first()
            .map(|address| crate::nodes::peer_id(address).to_owned())
            .ok_or_else(|| Failure::operation(format!("node {} has no address", self.receiver)))?;
        let node = state.node(self.common.node())?;
        let p2p = node.embedded().and_then(|node| node.p2p()).ok_or_else(|| {
            Failure::unsupported("view push refusals of a node in another process")
        })?;
        let timeout = Duration::from_millis(self.timeout_millis.unwrap_or(DEFAULT_TIMEOUT_MILLIS));
        let deadline = Instant::now() + timeout;
        loop {
            let status = state
                .block_on(p2p.sync_status())
                .map_err(|error| Failure::operation(error.to_string()))?;
            let count = self.refused(&status, &peer);
            if count == self.count && (self.count > 0 || settled(&status)) {
                return Ok(json!({ "count": count }));
            }
            if count > self.count || Instant::now() >= deadline {
                return Err(Failure::operation(format!(
                    "{} pushes of view {} to {} were refused with {}, not {}",
                    count,
                    self.view,
                    self.receiver,
                    self.reason.name(),
                    self.count
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Whether the node's view pushes have all been answered: nothing waits
/// for its sender or is being pushed.
fn settled(status: &Value) -> bool {
    status
        .get("view_push_pending_bytes")
        .and_then(Value::as_u64)
        .is_some_and(|pending| pending == 0)
}

/// How long the step waits for the count by default.
const DEFAULT_TIMEOUT_MILLIS: u64 = 20_000;

impl ExpectViewPushRefused {
    /// How many pushes of the view to `peer` the status lists as refused
    /// with the step's reason.
    fn refused(&self, status: &Value, peer: &str) -> u64 {
        status
            .get("view_push_refused")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|refused| {
                refused["view"] == self.view.as_str()
                    && refused["peer"] == peer
                    && refused["reason"] == self.reason.name()
            })
            .filter_map(|refused| refused["count"].as_u64())
            .sum()
    }
}

impl Action for ExpectViewPushRefused {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
