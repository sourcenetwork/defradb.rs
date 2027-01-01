use std::sync::Arc;
use std::time::Duration;

use blockstore::{Blockstore, DefraBlockstore};
use p2p::sync::pending_store::{pooled_pending_store, PendingDagStore};
use regolith::sync::Event;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::support::{addresses_of, failed};
use crate::hostile::blocks::{author, genesis, Fields};
use crate::hostile::peer::HostilePeer;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// A real Pinc root waits for its CAR while its replicator grant is removed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReplicatorPush {
    pub collection_id: Text,
    pub version_id: Text,
    pub revoke: bool,
    #[serde(default)]
    pub expected_data: Value,
    #[serde(default)]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PendingReplicatorPush {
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
        let node = node
            .embedded()
            .ok_or_else(|| Failure::unsupported("pending replicator push needs a Rust node"))?;
        let p2p = node
            .p2p()
            .ok_or_else(|| Failure::operation("node has no P2P".into()))?;
        let addresses = addresses_of(state, &[self.common.node()])?;
        let fragment = Arc::new(genesis(
            &Fields::new(vec![(
                "name".into(),
                document::NormalValue::String("Protected".into()),
            )]),
            self.version_id.as_str(),
            &author(0x11),
            1,
        ));
        let release = Arc::new(Event::new());
        let edge = edge::testing::edge();
        edge.block_on(async {
            let peer =
                HostilePeer::dial_with_car(&addresses, Some((fragment.clone(), release.clone())))
                    .await;
            let address = peer.peer_id();
            p2p.add_replicator(
                vec!["Users".into()],
                Some(&address),
                defra_node::ReplicationFilters::new(),
                Vec::new(),
                None,
            )
            .await
            .map_err(failed)?;
            let reply = peer.push_root(&fragment, fragment.root, self.collection_id.as_str()).await;
            if let Some(error) = reply.err_message {
                return Err(Failure::operation(error));
            }
            let db = node.database();
            let pending = pooled_pending_store(
                Arc::new(PendingDagStore::new(db.store().clone())),
                db.pool(),
            );
            let records = pending.load_all().await.map_err(failed)?;
            let record = records
                .iter()
                .find(|(cid, _)| *cid == fragment.root)
                .ok_or_else(|| Failure::operation("root was not pending".into()))?;
            if !record.1.is_explicit_replicator {
                return Err(Failure::operation(
                    "pending root did not retain its ingress grant".into(),
                ));
            }
            if self.revoke {
                p2p.remove_replicator(Vec::new(), Some(&peer.peer_id()))
                    .await
                    .map_err(failed)?;
            }
            let blocks = DefraBlockstore::new(db.store().clone(), true).placed_on(db.pool());
            release.set();
            let outcome = workers::timeout(Duration::from_secs(120), async {
                loop {
                    let mut complete = true;
                    for (cid, _) in &fragment.blocks {
                        complete &= blocks.has(cid).await.map_err(failed)?;
                    }
                    if complete {
                        break;
                    }
                    edge.sleep(Duration::from_millis(20)).await;
                }
                if self.revoke {
                    // A claim is counted before its merge runs, so one claim
                    // proves nothing. Wait for a second claim after the DAG
                    // completed: retries are spaced by backoff, so the first
                    // post-completion attempt has decided by then. A root
                    // that merged or left the pending set has decided too.
                    let dispatched = || async {
                        Ok::<_, Failure>(
                            p2p.sync_status().await.map_err(failed)?["pending_dag_retry_dispatched"]
                                .as_u64()
                                .unwrap_or(0),
                        )
                    };
                    let initial = dispatched().await?;
                    loop {
                        if blocks.is_merged(&fragment.root).await.map_err(failed)? {
                            break;
                        }
                        let still_pending = pending
                            .load_all()
                            .await
                            .map_err(failed)?
                            .iter()
                            .any(|(cid, _)| *cid == fragment.root);
                        if !still_pending || dispatched().await? >= initial + 2 {
                            break;
                        }
                        edge.sleep(Duration::from_millis(20)).await;
                    }
                } else {
                    while !blocks.is_merged(&fragment.root).await.map_err(failed)? {
                        edge.sleep(Duration::from_millis(20)).await;
                    }
                }
                let check_db = db.clone();
                let doc = fragment.doc_id.parse::<document::DocID>().expect("fixture DocID");
                let stored = workers::run_on(db.pool(), workers::Target::LeastLoaded, move || async move {
                    let txn = check_db.new_txn(true).await?;
                    let collection = check_db.get_collection("Users")?.expect("scenario created Users");
                    let found = collection.get_by_doc_id(&txn.datastore()?, &txn.systemstore()?, &doc).await?;
                    Ok::<_, db::Error>(found.is_some())
                }).await.map_err(failed)?.map_err(failed)?;
                Ok(json!({"merged": blocks.is_merged(&fragment.root).await.map_err(failed)?, "stored": stored}))
            })
            .await
            .map_err(|_| {
                Failure::operation("pending root did not settle after CAR release".into())
            })?;
            state.pushers.keep(peer);
            outcome
        })
        .map_err(failed)?
    }
}

impl Action for PendingReplicatorPush {
    type TState = State;
    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
