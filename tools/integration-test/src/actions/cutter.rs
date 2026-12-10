//! The `cutter.add` action: registers a WASM module as the `@chunk` cutter a
//! definition names, in process, since no URL route registers one.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// The module is read from the file `path` on the test's machine, or, with no
/// `path`, from the WASM crate `krate` under `tools/lenses`, built first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCutter {
    /// The name a field's `@chunk(cutter: "<name>")` writes.
    pub name: String,
    /// The version a field's `@chunk(cutterVersion: n)` writes; the first when
    /// the test names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// A WASM crate under `tools/lenses`, built for wasm32 before the
    /// registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    /// The file holding the module's bytes, when the test built them itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The bytes to register, when the test writes them itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl AddCutter {
    /// The module's bytes: the test's own, or the file it names, or the crate
    /// under `tools/lenses` built for wasm32.
    fn module(&self) -> Result<Vec<u8>, Failure> {
        if let Some(bytes) = &self.bytes {
            return Ok(bytes.as_str().as_bytes().to_vec());
        }
        if let Some(path) = &self.path {
            return std::fs::read(path)
                .map_err(|error| Failure::operation(format!("read {path}: {error}")));
        }
        match &self.krate {
            Some(krate) => crate::wasm_lens::wasm_cutter(krate)
                .module_bytes()
                .map_err(|error| Failure::operation(error.to_string())),
            None => Err(Failure::operation(
                "addCutter names no module: set `bytes`, `path` or `krate`".into(),
            )),
        }
    }

    fn version(&self) -> u32 {
        self.version.unwrap_or(1)
    }
}

impl Op for AddCutter {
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
        let node = state.node_on(self.common.node())?;
        let bytes = self.module()?;
        let hash = node
            .add_cutter(&self.name, self.version(), &bytes)
            .map_err(|error| Failure::operation(error.to_string()))?;
        Ok(json!({ "cutterHash": hash }))
    }
}

impl Action for AddCutter {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
