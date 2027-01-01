use cid::Cid;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::corekv::IterOptions;
use storage::keys::view::ViewGroupHeadKey;
use storage::merge::head_set::Set;
use testo::prelude::*;

use super::poll::{self, Seen};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Waits until every group of the output `view` serves on the node has
/// exactly `heads` current versions: one for a group that is not split. Reads
/// the node's own store, so it runs on a node in this process.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForGroupHeads {
    pub view: String,
    pub heads: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl WaitForGroupHeads {
    /// The current versions of each group the view serves.
    fn groups(&self, state: &State) -> crate::Result<Vec<Vec<String>>> {
        let node = state.node(self.common.node())?.core().ok_or_else(|| {
            Failure::unsupported(format!("{} on a node in another process", Self::name()))
        })?;
        let database = node.database();
        let view = database
            .get_collection(&self.view)
            .map_err(|e| Failure::operation(e.to_string()))?
            .ok_or_else(|| Failure::operation(format!("no view {}", self.view)))?
            .schema()
            .root_id;
        state.block_on(async {
            let txn = database.new_txn(true).await.unwrap();
            let headstore = txn.headstore().unwrap();
            let record = views::generation::read_record(&headstore, view)
                .await
                .unwrap();
            let mut groups = Vec::new();
            if let Some(serving) = record.serving {
                let prefix = ViewGroupHeadKey::generation_prefix(view, serving.id);
                let mut iter = headstore
                    .iterator(IterOptions::new().with_prefix(prefix))
                    .await
                    .unwrap();
                while let Some(pair) = iter.next().await.unwrap() {
                    let set = Set::read(&pair.value).expect("a head set decodes");
                    groups.push(
                        set.live()
                            .map(|(name, _)| Cid::try_from(name).unwrap().to_string())
                            .collect(),
                    );
                }
                iter.close().await.unwrap();
            }
            let _ = txn.discard();
            Ok(groups)
        })
    }
}

impl Op for WaitForGroupHeads {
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
        poll::until(
            &format!(
                "{} current versions in each group of {}",
                self.heads, self.view
            ),
            poll::timeout(self.timeout_millis),
            || {
                let groups = self.groups(state)?;
                Ok(
                    match !groups.is_empty() && groups.iter().all(|g| g.len() == self.heads) {
                        true => Seen::Reached(json!({})),
                        false => Seen::Not(format!("{groups:?}")),
                    },
                )
            },
        )
    }
}

impl Action for WaitForGroupHeads {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
