use std::time::{Duration, Instant};

use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

const DEFAULT_WAIT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Waits for a Rust node's replicator row to return to active after replay.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForReplicatorActive {
    pub peer_id: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitForReplicatorActive {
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
        let node = state.node(self.common.node())?;
        let core = node.core().ok_or_else(|| {
            Failure::unsupported(format!("{} on a node in another process", Self::name()))
        })?;
        let wait = self
            .within_millis
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_WAIT);
        let deadline = Instant::now() + wait;
        loop {
            let stored = state
                .block_on(
                    core.database()
                        .peerstore()
                        .get_replicator(self.peer_id.as_str()),
                )
                .map_err(|error| Failure::operation(error.to_string()))?;
            if let Some(stored) = stored {
                let info = p2p::ReplicatorInfo::from_bytes(&stored)
                    .map_err(|error| Failure::operation(error.to_string()))?;
                if info.status == p2p::ReplicatorStatus::Active {
                    return Ok(json!({}));
                }
            }
            if Instant::now() >= deadline {
                return Err(Failure::operation(format!(
                    "replicator {} did not become active within {wait:?}",
                    self.peer_id.as_str()
                )));
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Action for WaitForReplicatorActive {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
