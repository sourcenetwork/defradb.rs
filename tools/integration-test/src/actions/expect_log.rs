use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::log_capture;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// How long `ExpectLog` waits for its line.
const LOG_TIMEOUT: Duration = Duration::from_secs(10);
const LOG_POLL: Duration = Duration::from_millis(20);

/// Waits, with a deadline, until an in-process node has logged a line at
/// `level` (`warn` or `error`) that contains `contains`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectLog {
    pub level: String,
    pub contains: Text,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectLog {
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
        if state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(format!(
                "{} on a Go node",
                Self::name()
            )));
        }
        let level = match self.level.as_str() {
            "warn" => tracing::Level::WARN,
            "error" => tracing::Level::ERROR,
            other => {
                return Err(Failure::operation(format!(
                    "{}: level {other} is not kept; use warn or error",
                    Self::name()
                )))
            }
        };
        let wanted = self.contains.as_str();
        let deadline = Instant::now() + LOG_TIMEOUT;
        loop {
            let lines = log_capture::lines();
            if lines
                .iter()
                .any(|line| line.level == level && line.text.contains(wanted))
            {
                return Ok(json!({}));
            }
            if Instant::now() >= deadline {
                let kept: Vec<_> = lines
                    .iter()
                    .map(|line| format!("{} {}", line.level, line.text))
                    .collect();
                return Err(Failure::operation(format!(
                    "no {level} line containing {wanted:?} after {LOG_TIMEOUT:?}; kept {kept:?}"
                )));
            }
            std::thread::sleep(LOG_POLL);
        }
    }
}

impl Action for ExpectLog {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
