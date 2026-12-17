use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Receive a definition block without installing its version. PatchCollection
/// only accepts version CIDs the node already holds. This fixture supplies the
/// same input as a peer; the client still has to install it with a patch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReceiveCollectionVersion {
    pub parent: Text,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReceiveCollectionVersion {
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
        self.common.plain(Self::name())?;
        let core = state.node(self.common.node())?.core().ok_or_else(|| {
            Failure::unsupported(format!("{} on a node in another process", Self::name()))
        })?;
        let parent = cid::Cid::try_from(self.parent.as_str())
            .map_err(|error| Failure::operation(error.to_string()))?;
        let block = schema::generate_collection_block_full(None, &[], 2, &[parent])
            .map_err(|error| Failure::operation(error.to_string()))?;
        let store = DefraBlockstore::new(Arc::clone(core.database().store()), false);
        state
            .block_on(store.put(&block.cid, &block.bytes))
            .map_err(|error| Failure::operation(error.to_string()))?;
        Ok(json!({"versionID": block.cid.to_string()}))
    }
}

impl Action for ReceiveCollectionVersion {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
