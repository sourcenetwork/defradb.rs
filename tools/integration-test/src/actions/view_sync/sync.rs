use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::children::{on, run_child};
use super::refusal::ViewSyncRefusal;
use crate::actions::SyncDocs;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// `SyncDocuments` naming `view` (`defra.view.sync.pull.sync_documents`):
/// pulls the view's output from the connected peers and expects it to
/// return, or, with `expectedRefusal`, to fail with that refusal's text.
/// `docIDs` is empty for a pull; a view refuses any.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncView {
    pub view: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "docIDs")]
    pub doc_ids: Vec<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_refusal: Option<ViewSyncRefusal>,
    /// The call fails unless it returns within this many milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for SyncView {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, _state: &State) -> crate::Result<Value> {
        Err(Failure::unsupported(format!(
            "{} with retry or eventually",
            Self::name()
        )))
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        let step = SyncDocs {
            collection: self.view.clone(),
            doc_ids: self.doc_ids.clone(),
            expected_error: self.expected_refusal.as_ref().map(|r| r.text(&self.view)),
            within_millis: self.within_millis,
            common: on(self.common.node(), self.common.identity_seed),
            ..Default::default()
        };
        run_child(state, step.into());
        Ok(json!({}))
    }
}

impl Action for SyncView {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
