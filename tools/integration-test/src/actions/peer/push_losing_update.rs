use std::time::{Duration, Instant};

use document::NormalValue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::actions::peer::support::{addresses_of, document_heads};
use crate::hostile::blocks::{author, losing_update, Held};
use crate::hostile::peer::HostilePeer;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// How long the node has to merge the update.
const MERGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Pushes an update of the document `docID`'s `field` to the node from a
/// peer that is not a defra node and holds no key. The update's field block
/// is plaintext, names the field's heads as its parents and has a lower
/// priority than they have, so the node merges it, the field keeps its
/// value, and the block becomes the field's only head. Waits until it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushLosingUpdate {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: Text,
    pub field: String,
    pub value: String,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PushLosingUpdate {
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
        let node = self.common.node();
        let addresses = addresses_of(state, &[node])?;
        let schema = crate::actions::view_sync::core(state, node)?
            .database()
            .get_collection(&self.collection)
            .map_err(|e| Failure::operation(e.to_string()))?
            .ok_or_else(|| Failure::operation(format!("no collection {}", self.collection)))?
            .schema()
            .clone();
        let doc_id = self.doc_id.as_str();
        let heads = document_heads(state, node, doc_id)?;
        let (composite, field) = (heads.of("C"), heads.of(&self.field));
        let held = Held {
            doc_id: doc_id.to_owned(),
            version_id: schema.version_id.clone(),
            composite: (
                composite.iter().map(|(cid, _)| *cid).collect(),
                composite.iter().map(|(_, p)| *p).max().unwrap_or(0),
            ),
            field: (
                field.iter().map(|(cid, _)| *cid).collect(),
                field.iter().map(|(_, p)| *p).min().unwrap_or(0),
            ),
        };
        if held.field.1 < 2 {
            return Err(Failure::operation(format!(
                "{} must have been updated, so that a later block can lose to it",
                self.field
            )));
        }
        let (fragment, block) = losing_update(
            &held,
            &self.field,
            &NormalValue::String(self.value.clone()),
            &author(0x22),
        );
        let (peer, reply) = edge::testing::edge()
            .block_on(async move {
                let peer = HostilePeer::dial_giving(&addresses, &fragment).await;
                let reply = peer
                    .push_root(&fragment, fragment.root, &schema.collection_id)
                    .await;
                (peer, reply)
            })
            .map_err(|e| Failure::operation(format!("push did not run: {e}")))?;
        if let Some(refusal) = reply.err_message {
            return Err(Failure::operation(refusal));
        }
        let started = Instant::now();
        loop {
            let heads = document_heads(state, node, doc_id)?.of(&self.field);
            if heads.len() == 1 && heads[0].0 == block {
                break;
            }
            if started.elapsed() > MERGE_TIMEOUT {
                return Err(Failure::operation(format!(
                    "the node did not merge the update: the field's heads are {heads:?}"
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(peer);
        Ok(json!({}))
    }
}

impl Action for PushLosingUpdate {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
