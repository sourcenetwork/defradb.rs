use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use db::merge::head_provider::DbHeadProvider;
use p2p::sync::DocumentHeadProvider;
use rapidhash::RapidHashSet;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Stages real source blocks, without applying them, before an explicit DocSync.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageDocSync {
    pub source: String,
    pub doc_id: Text,
    pub complete: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for StageDocSync {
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
        let core = |name: &str| {
            state.node(name)?.core().ok_or_else(|| {
                Failure::unsupported(format!("StageDocSync needs an embedded Rust node: {name}"))
            })
        };
        let source = core(&self.source)?;
        let target = core(self.common.node())?;
        state.block_on(async {
            let from = DefraBlockstore::new(Arc::clone(source.database().store()), true);
            let to = DefraBlockstore::new(Arc::clone(target.database().store()), true);
            let heads = DbHeadProvider::new(source.database().clone())
                .get_document_heads(self.doc_id.as_str())
                .await
                .map_err(|error| Failure::operation(error.to_string()))?;
            assert!(
                !heads.is_empty(),
                "source document must have real composite heads"
            );
            let mut pending = heads.clone();
            let mut seen = RapidHashSet::default();
            while let Some(cid) = pending.pop() {
                if !seen.insert(cid) {
                    continue;
                }
                let data = from.get(&cid).await.unwrap().expect("source DAG block");
                if self.complete {
                    pending.extend(defra_core::Block::from_dag_cbor(&data).unwrap().all_links());
                }
                to.put(&cid, &data).await.unwrap();
            }
            for head in heads {
                assert!(to.has(&head).await.unwrap());
                assert!(
                    !to.is_merged(&head).await.unwrap(),
                    "staging must not merge a head"
                );
                if !self.complete {
                    let data = to.get(&head).await.unwrap().unwrap();
                    let links = defra_core::Block::from_dag_cbor(&data).unwrap().all_links();
                    assert!(
                        !links.is_empty(),
                        "incomplete fixture must have linked blocks"
                    );
                    let mut missing = false;
                    for link in links {
                        missing |= !to.has(&link).await.unwrap();
                    }
                    assert!(missing, "the held head must require an actual DAG fetch");
                }
            }
            Ok(json!({}))
        })
    }
}

impl Action for StageDocSync {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
