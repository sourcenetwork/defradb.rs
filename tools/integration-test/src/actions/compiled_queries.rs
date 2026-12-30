use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

macro_rules! compiled_queries_op {
    ($action:ident) => {
        impl Action for $action {
            type TState = State;

            fn execute(&self, state: &mut State) {
                crate::scenario::execute(self, state);
            }
        }
    };
}

fn report(state: &State, node: &str) -> crate::Result<Value> {
    Ok(match state.node_on(node)?.compiled_query_stats() {
        Some(stats) => json!({
            "enabled": true,
            "answered": stats.answered,
            "repeated": stats.repeated,
            "prepared": stats.prepared,
            "compiled": stats.compiled,
            "loaded": stats.loaded,
            "shared": stats.shared,
            "received": stats.received,
            "refused": stats.refused,
            "unsent": stats.unsent,
            "failed": stats.failed,
        }),
        None => json!({ "enabled": false }),
    })
}

/// Reads what the in-process node's compiled queries have done.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledQueryReport {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for CompiledQueryReport {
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
        self.common.plain(Self::name())?;
        report(state, self.common.node())
    }
}

compiled_queries_op!(CompiledQueryReport);

/// Reads the compiled-query files the node's store directory holds: how many
/// end in `.sgax` and how many bytes they add up to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledQueryFiles {
    /// When set, the report also says whether the files stay within it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn files_in(dir: &Path) -> std::io::Result<(u64, u64)> {
    let mut count = 0;
    let mut bytes = 0;
    if !dir.exists() {
        return Ok((0, 0));
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "sgax") {
            count += 1;
            bytes += entry.metadata()?.len();
        }
    }
    Ok((count, bytes))
}

impl Op for CompiledQueryFiles {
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
        self.common.plain(Self::name())?;
        let node = state.node(self.common.node())?;
        let dir = node
            .spec
            .dir
            .as_ref()
            .map(|dir| db::compiled_queries::cache_dir_in(dir.path()));
        let (files, bytes) = match &dir {
            Some(dir) => files_in(dir).map_err(|error| Failure::operation(error.to_string()))?,
            None => (0, 0),
        };
        let mut seen = json!({
            "onDisk": dir.is_some(),
            "files": files,
            "bytes": bytes,
        });
        if let Some(limit) = self.limit_bytes {
            seen["withinLimit"] = json!(bytes <= limit);
        }
        Ok(seen)
    }
}

compiled_queries_op!(CompiledQueryFiles);
