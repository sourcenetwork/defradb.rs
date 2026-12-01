use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::corekv::Key;
use storage::keys::systemstore::LensConfigKey;
use testo::prelude::*;

/// Changes a local lens file, optionally restoring its pre-snapshot config.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensFile {
    pub path: String,
    pub contents: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_from: Option<String>,
    pub legacy_lens: Option<Text>,
    #[serde(default)]
    pub remove_root: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LensFile {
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
        match (&self.contents, &self.copy_from) {
            (Some(bytes), None) => std::fs::write(&self.path, bytes),
            (None, Some(source)) => std::fs::copy(source, &self.path).map(|_| ()),
            (None, None) => std::fs::remove_file(&self.path),
            (Some(_), Some(_)) => {
                return Err(Failure::operation(
                    "set contents or copyFrom, not both".into(),
                ))
            }
        }
        .map_err(|error| Failure::operation(error.to_string()))?;
        if let Some(id) = &self.legacy_lens {
            let node = state.node_on(self.common.node())?;
            state.block_on(async {
                let txn = node.database().new_txn(false).await.unwrap();
                let store = txn.systemstore().unwrap();
                let key = LensConfigKey::new(id.as_str()).bytes();
                let bytes = store.get(&key).await.unwrap().unwrap();
                let mut config: Value = serde_json::from_slice(&bytes).unwrap();
                drop(bytes);
                let modules = config["Lenses"].as_array_mut().unwrap();
                assert_eq!(modules.len(), 1);
                let module = modules[0].as_object_mut().unwrap();
                module.remove("Module");
                module.insert("Path".into(), json!(self.path));
                store
                    .set(&key, &serde_json::to_vec(&config).unwrap())
                    .await
                    .unwrap();
                drop(store);
                if self.remove_root {
                    let root = id.as_str().parse::<cid::Cid>().unwrap();
                    txn.blockstore()
                        .unwrap()
                        .delete(&root.to_bytes())
                        .await
                        .unwrap();
                }
                txn.commit().await.unwrap();
            });
        }
        Ok(json!({}))
    }
}

impl Action for LensFile {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
