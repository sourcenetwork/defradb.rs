#![cfg(feature = "p2p")]

//! A node's shutdown stops the merges its P2P replication handed to the
//! worker pool and waits for them before the database starts to close, so a
//! merge caught waiting on a merge validator does not hold the close for the
//! pool's stop deadline, and its block is merged again on the next start.

#[path = "support/clock.rs"]
mod clock;
#[path = "support/outcome.rs"]
mod outcome;
mod pinc_peers;

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use db::merge::governance::{MergeCandidate, MergeValidator, MergeVerdict, MergeView};
use defra_node::{AccessHooks, NodeBuilder};
use events::{EventName, MessageData};
use outcome::Result;
use pinc_peers::{connect, create, doc_ids, pinc_config, replicate, Node};
use regolith::sync::{Event, OnceCell};

const SDL: &str = "type Note { body: String }";

/// How long each step may take before the test gives up on it.
const STEP: Duration = Duration::from_secs(30);

/// A shutdown that waited out the pool's stop deadline (30 s) for a merge
/// takes at least this long; one that stopped the merge is far quicker.
const QUICK: Duration = Duration::from_secs(15);

/// Never answers a verdict. When a merge waiting on it is dropped, records
/// whether its database had started to close by then. It holds the database
/// weakly: the database holds it, and a strong handle would keep the store
/// and its lock alive past the node.
#[derive(Default)]
struct Hold {
    entered: Event,
    database: OnceCell<Weak<db::DB<storage::RegolithStore>>>,
    ended_open: Event,
    ended_closing: Event,
}

/// The verdict in progress; dropped with the merge that waits on it.
struct Pending<'hold>(&'hold Hold);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let closing = self
            .0
            .database
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|database| database.is_closed());
        if closing {
            self.0.ended_closing.set();
        } else {
            self.0.ended_open.set();
        }
    }
}

#[async_trait]
impl MergeValidator for Hold {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> std::result::Result<MergeVerdict, String> {
        let _pending = Pending(self);
        self.entered.set();
        std::future::pending().await
    }
}

/// Records the first composite it is asked about, and accepts every one
/// once `release` is set.
#[derive(Default)]
struct Accept {
    asked: OnceCell<String>,
    judged: Event,
    release: Event,
}

#[async_trait]
impl MergeValidator for Accept {
    async fn validate(
        &self,
        candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> std::result::Result<MergeVerdict, String> {
        let _ = self.asked.set(candidate.cid.to_string());
        self.judged.set();
        self.release.wait().await;
        Ok(MergeVerdict::Accept)
    }
}

/// A node over `path` whose `Note` merges `validator` judges.
async fn governed(path: &Path, validator: Arc<dyn MergeValidator>) -> Result<Node> {
    Ok(NodeBuilder::default()
        .data_path(path)
        .with_pinc(pinc_config())
        .with_access_hooks(AccessHooks::new(["Note"]).with_merge_validator(validator))
        .build()
        .await?)
}

#[test]
#[mantra_macros::req_test("defra.p2p.shutdown_merges")]
fn shutdown_ends_a_replication_merge_held_in_a_validator_before_the_close() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let edge = edge::testing::edge();
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("receiver");

            // The receiver's replication loop merges a replicated composite
            // on the pool, and the merge waits on a verdict that never comes.
            let author = NodeBuilder::default()
                .with_pinc(pinc_config())
                .build()
                .await?;
            author.add_collection(SDL).await?;
            let hold = Arc::new(Hold::default());
            let receiver = governed(&path, hold.clone()).await?;
            assert!(
                hold.database.set(Arc::downgrade(receiver.database())).is_ok(),
                "the database is set once"
            );
            receiver.add_collection(SDL).await?;
            connect(&author, &receiver).await?;
            let (doc_id, composite) = create(&author, "Note", r#"body: "held""#).await?;
            replicate(&author, &receiver, &["Note"]).await?;
            edge.timeout(STEP, hold.entered.wait())
                .await
                .expect("the receiver never merged the replicated composite");
            author.shutdown().await?;

            let started = Instant::now();
            receiver.shutdown().await?;
            let took = started.elapsed();
            drop(receiver);

            assert!(
                hold.ended_open.is_set() && !hold.ended_closing.is_set(),
                "a held merge ran on into the database's close (ended before it: {}, ended in it: {})",
                hold.ended_open.is_set(),
                hold.ended_closing.is_set()
            );
            assert!(
                took < QUICK,
                "shutdown took {took:?}, waiting out the pool's stop deadline for the merge"
            );

            // The stopped merge did not commit and its block stayed pending:
            // the next start merges the same composite again.
            let accept = Arc::new(Accept::default());
            let receiver = governed(&path, accept.clone()).await?;
            edge.timeout(STEP, accept.judged.wait())
                .await
                .expect("the restarted receiver never merged the stopped composite again");
            assert_eq!(
                accept.asked.get().map(String::as_str),
                Some(composite.as_str()),
                "the restart merges the composite the stopped merge held"
            );
            let merges = receiver
                .event_bus()
                .subscribe(&[EventName::MergeComplete])
                .into_receiver();
            accept.release.set();
            edge.timeout(STEP, async {
                while let Ok(message) = merges.recv().await {
                    if let MessageData::MergeComplete(merge) = message.data {
                        if merge.doc_id == doc_id {
                            return;
                        }
                    }
                }
            })
            .await
            .expect("the restarted receiver never finished merging the document");
            assert_eq!(
                doc_ids(&receiver, "Note").await?,
                [doc_id],
                "the document the stopped merge held is visible after the restart"
            );
            receiver.shutdown().await?;
            Ok(())
        })
        .unwrap()
}
