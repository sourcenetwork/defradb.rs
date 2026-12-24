use crate::actions::shared::Lens;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::Text;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Patches the collection definitions, optionally with a lens that migrates the data, and optionally while a document is being added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchCollection {
    pub patch: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<Lens>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[serde(rename = "async")]
    pub r#async: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "document")]
    pub doc_map: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PatchCollection {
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
        self.check_arguments()?;
        let migration = self.lens.as_ref().map(Lens::to_wire);
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(self.txn, self.common.identity_seed),
        );
        state
            .block_on(async {
                scope
                    .on(&node)
                    .patch_collection(self.patch.as_str(), migration.as_ref())
                    .await
            })
            .map(|()| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl PatchCollection {
    /// Fails on the arguments no client supports yet.
    fn check_arguments(&self) -> crate::Result<()> {
        self.common.client_identity(Self::name())?;
        let unsupported = [
            ("async", self.r#async),
            ("collection", self.collection.is_some()),
            ("document", self.doc_map.is_some()),
        ];
        match unsupported.iter().find(|(_, set)| *set) {
            Some((name, _)) => Err(Failure::unsupported(format!(
                "{} argument {name}",
                Self::name()
            ))),
            None => Ok(()),
        }
    }
}

impl PatchCollection {
    /// The patch as the node reads it: a Go node gets Go's spelling of the
    /// view settings, and fails on a setting Go has none for.
    fn patch_on(&self, state: &State) -> crate::Result<String> {
        let patch = self.patch.as_str();
        if !state.node(self.common.node())?.is_go() {
            return Ok(patch.to_owned());
        }
        crate::actions::shared::patch_for_go(patch)
            .map_err(|e| Failure::unsupported(format!("{} {e} on a Go node", Self::name())))
    }
}

impl Action for PatchCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for PatchCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.check_arguments()?;
            let txn = state.txn_id(action.txn);
            let patch = action.patch_on(state)?;
            let migration = action.lens.as_ref().map(Lens::to_wire);
            let in_txn = txn.is_some();
            state
                .http_as(
                    action.common.node(),
                    action.common.identity_seed,
                    |client| async move {
                        client
                            .patch_collection(txn.as_deref(), &patch, migration.as_ref())
                            .await
                    },
                )?
                .map_err(|e| Failure::operation(e.to_string()))?;
            if !in_txn {
                state.wait_for_indexes_built(action.common.node())?;
            }
            Ok(json!({}))
        });
    }
}

impl CliRun for PatchCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.check_arguments()?;
            let migration = action.lens.as_ref().map(|lens| lens.to_wire().to_string());
            let mut args = vec!["collection", "patch", action.patch.as_str()];
            args.extend(migration.as_deref());
            state
                .defra_client_as_harness(
                    action.common.node(),
                    action.txn,
                    action.common.identity_seed,
                    &args,
                )
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}
