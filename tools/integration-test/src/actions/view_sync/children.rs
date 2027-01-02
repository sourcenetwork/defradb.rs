//! Running a view sync step as the client actions it is made of, each as the
//! test's client runs it.

use testo::prelude::*;

use crate::actions::Actions;
use crate::scenario::Common;
use crate::test_case::State;

/// Runs `step` as the test's client runs it; a step that fails fails the test
/// with its own message.
pub(super) fn run_child(state: &mut State, step: Actions) {
    step.for_client(state.client_type()).execute(state);
}

/// The options of a child step run on `node` as client identity `identity`.
pub(super) fn on(node: &str, identity: Option<u64>) -> Common {
    Common {
        node: Some(node.to_owned()),
        identity_seed: identity,
        ..Default::default()
    }
}
