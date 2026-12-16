use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::corekv::Key;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};
use testo::prelude::*;

/// The bytes written over a corrupted definition: not JSON, so the
/// definition no longer decodes.
const CORRUPT: &[u8] = b"{not-json";

/// Overwrites the stored definition of the collection's active version with
/// bytes that do not decode, keeping its name and version indexes, as a
/// damaged store would; `restore` writes back the definition the corruption
/// replaced. Runs on the Rust node's own store, so under every client but go-http.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorruptCollectionDefinition {
    pub collection: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl CorruptCollectionDefinition {
    /// Where the definition the corruption replaced is kept until `restore`.
    fn capture(&self) -> String {
        format!(
            "corruptCollectionDefinition/{}/{}",
            self.common.node(),
            self.collection
        )
    }
}

impl Op for CorruptCollectionDefinition {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run_mut(&self, state: &mut State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let capture = self.capture();
        let written = match self.restore {
            true => {
                let kept = state.captures.remove(&capture).ok_or_else(|| {
                    Failure::operation(format!("{} was never corrupted", self.collection))
                })?;
                kept.as_str().unwrap_or_default().as_bytes().to_vec()
            }
            false if state.captures.contains_key(&capture) => {
                return Err(Failure::operation(format!(
                    "{} is already corrupted; restore it first",
                    self.collection
                )))
            }
            false => CORRUPT.to_vec(),
        };
        let node = state.node(self.common.node())?.core().ok_or_else(|| {
            Failure::unsupported(format!("{} on a node in another process", Self::name()))
        })?;
        let replaced = state.block_on(async {
            let txn = node.database().new_txn(false).await.unwrap();
            let store = txn.systemstore().unwrap();
            let version_id = store
                .get(&CollectionNameKey::new(&self.collection).bytes())
                .await
                .unwrap()
                .ok_or_else(|| Failure::operation(format!("no collection {}", self.collection)))?;
            let key = CollectionKey::new(String::from_utf8(version_id.to_vec()).unwrap()).bytes();
            let replaced = store.get(&key).await.unwrap().unwrap().to_vec();
            store.set(&key, &written).await.unwrap();
            drop(store);
            txn.commit().await.unwrap();
            Ok::<_, Failure>(replaced)
        })?;
        if !self.restore {
            let replaced = String::from_utf8(replaced).unwrap();
            state.captures.insert(capture, json!(replaced));
        }
        Ok(json!({}))
    }
}

impl Action for CorruptCollectionDefinition {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
