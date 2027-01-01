use std::time::{Duration, Instant};

use crate::actions::BlobGet;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Long enough for the read's request to be on its way to the frozen node.
const SENT: Duration = Duration::from_millis(500);

/// Kills a `NewNode { process }` with SIGKILL while another node waits for its
/// answer, and starts it again. The node is frozen first, so it never answers
/// what `read` asks of it before it dies.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillWhileReading {
    pub read: BlobGet,
    /// The longest the read may go on once the node is back.
    pub within_millis: u64,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for KillWhileReading {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }
}

impl Action for KillWhileReading {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let header = Self {
            read: BlobGet::default(),
            ..self.clone()
        };
        crate::scenario::execute_mut(&header, state, |header: &Self, state: &mut State| {
            header.common.plain(Self::name())?;
            let name = header.common.node();
            state.freeze_node(name)?;
            let mut reading = state.clone();
            std::thread::scope(|scope| {
                let read = scope.spawn(move || self.read.execute(&mut reading));
                std::thread::sleep(SENT);
                if read.is_finished() {
                    return Err(Failure::operation(format!(
                        "the read ended without waiting for node {name}"
                    )));
                }
                state.kill_node(name, false)?;
                state.restart_node(name)?;
                let back = Instant::now();
                if let Err(panic) = read.join() {
                    std::panic::resume_unwind(panic);
                }
                let took = back.elapsed();
                match took <= Duration::from_millis(header.within_millis) {
                    true => Ok(json!({})),
                    false => Err(Failure::operation(format!(
                        "the read went on for {took:?} after node {name} was back"
                    ))),
                }
            })
        });
    }
}
