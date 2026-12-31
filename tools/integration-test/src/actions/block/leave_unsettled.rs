use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use defra_core::block::Block;
use rapidhash::{HashSetExt, RapidHashSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::corekv::{IterOptions, Key};
use storage::keys::blockstore::{BlockstoreKey, ToMergeIndexKey};
use storage::stores::blockstore::{import_marker_value, now_unix};
use testo::prelude::*;

/// Where an import marks what it created, in the system store: the db crate
/// keeps the keys private
/// (`crates/database/db/src/backup/car_import/record.rs`, `CREATED`).
const CREATED: &str = "/backup/created/";

/// Leaves the document heads in `cids`, which the node merged, as an import
/// that stopped between the commit that merged them and the write that marks
/// their blocks merged leaves them, all in one transaction:
///
/// - each head, and each block under it that the node holds, a commit's
///   signature included, walked as `Restore::settle` walks a document's head
///   (`restore.rs`), is one an import stored and has not marked merged;
/// - no backup has the mark that it created a document owning a block of
///   `cids` by its DocID (`record.rs`, `doc_mark`), which an import writes
///   only after the merged mark. The mark by genesis (`genesis_mark`) stays:
///   it is written before the document's blocks.
///
/// `marks`, when given, is how many DocID marks there must have been: a
/// document no import created has none. Runs on the Rust node's own store, so
/// under every client but go-http.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveUnsettled {
    pub cids: Vec<Text>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<usize>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for LeaveUnsettled {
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
        self.common.plain(Self::name())?;
        let held = super::held::<Self>(&self.common, &self.cids, state)?;
        if self.cids.is_empty() || held.contains(&false) {
            return Err(Failure::operation(format!(
                "{}: the node does not hold every block",
                Self::name()
            )));
        }
        let node = state.node(self.common.node())?.core().ok_or_else(|| {
            Failure::unsupported(format!("{} on a node in another process", Self::name()))
        })?;
        let removed = state.block_on(async {
            let txn = node.database().new_txn(false).await.unwrap();
            let blockstore = txn.blockstore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let mut owners = Vec::new();
            let mut walk = Vec::new();
            for cid in &self.cids {
                let cid = cid::Cid::try_from(cid.as_str()).unwrap();
                owners.extend(
                    db::docid::map::get_doc_ids_for_block(&systemstore, &cid.to_string())
                        .await
                        .unwrap(),
                );
                walk.push(cid);
            }
            let unmerged = import_marker_value(now_unix());
            let mut walked = RapidHashSet::new();
            while let Some(cid) = walk.pop() {
                if !walked.insert(cid) {
                    continue;
                }
                let key = BlockstoreKey::new(cid).bytes();
                let Some(bytes) = blockstore.get(&key).await.unwrap() else {
                    continue;
                };
                if let Ok(block) = Block::from_dag_cbor(&bytes) {
                    walk.extend(block.all_links());
                    walk.extend(block.signature);
                }
                blockstore
                    .set(&ToMergeIndexKey::new(cid).bytes(), &unmerged)
                    .await
                    .unwrap();
            }
            let mut iter = systemstore
                .iterator(
                    IterOptions::new()
                        .with_prefix(CREATED.as_bytes().to_vec())
                        .with_keys_only(true),
                )
                .await
                .unwrap();
            let mut marks = Vec::new();
            while let Some(pair) = iter.next().await.unwrap() {
                // `<header>/doc/<docID>`, under any backup's header.
                let doc_id = std::str::from_utf8(&pair.key)
                    .unwrap()
                    .strip_prefix(CREATED)
                    .and_then(|mark| mark.split_once("/doc/"))
                    .map(|(_, doc_id)| doc_id);
                if doc_id.is_some_and(|doc_id| owners.iter().any(|owner| owner == doc_id)) {
                    marks.push(pair.key.clone());
                }
            }
            iter.close().await.unwrap();
            drop(iter);
            for mark in &marks {
                systemstore.delete(mark).await.unwrap();
            }
            drop((blockstore, systemstore));
            txn.commit().await.unwrap();
            marks.len()
        });
        if self.marks.is_some_and(|marks| marks != removed) {
            return Err(Failure::operation(format!(
                "{}: expected {:?} DocID marks, found {removed}",
                Self::name(),
                self.marks
            )));
        }
        Ok(json!({}))
    }
}

impl Action for LeaveUnsettled {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
