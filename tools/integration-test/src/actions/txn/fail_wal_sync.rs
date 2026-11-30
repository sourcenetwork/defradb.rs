use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Arm a fault after the next commit's write-ahead log sync.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FailWalSync {
    #[serde(flatten)]
    pub common: Common,
}

impl Op for FailWalSync {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let node = state.node(self.common.node())?;
        let env = node.spec.wal_faults.as_ref().ok_or_else(|| {
            Failure::operation("start the node with WAL fault injection enabled".into())
        })?;
        env.fail_wal_sync();
        Ok(json!({}))
    }
}

impl Action for FailWalSync {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
