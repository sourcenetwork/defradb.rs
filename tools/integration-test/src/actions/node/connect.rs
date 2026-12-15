use serde::{Deserialize, Serialize};
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::nodes::NodeSpec;
use crate::scenario::DEFAULT_NODE;
use crate::test_case::State;

/// The identity seed of the default node, apart from every seed Go's
/// harness gives the nodes a test starts.
pub const DEFAULT_NODE_IDENTITY: u64 = 1 << 20;

/// Points the test at a fresh default node reached through `client_type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connect {
    pub client_type: ClientType,
}

impl Action for Connect {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.client_type = Some(self.client_type);
        // Go gives every node an identity. The default node has one too, so it
        // can sign the policy revisions and collection versions of callers
        // whose key it does not hold; it signs no block.
        let spec = NodeSpec {
            node_identity: Some(DEFAULT_NODE_IDENTITY),
            ..NodeSpec::default()
        };
        state.start_node(DEFAULT_NODE, spec);
    }
}
