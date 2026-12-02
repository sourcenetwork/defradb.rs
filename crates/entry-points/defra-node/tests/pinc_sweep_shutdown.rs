#![cfg(feature = "p2p")]

//! A node's shutdown stops the pinc peer's sweeps and waits for them before
//! its store starts to close, so a sweep caught in the middle of a merge does
//! not reach the close.

#[path = "support/clock.rs"]
mod clock;
#[path = "support/outcome.rs"]
mod outcome;
mod pinc_peers;

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cid::Cid;
use db::merge::governance::{MergeCandidate, MergeValidator, MergeVerdict, MergeView};
use defra_node::{AccessHooks, NodeBuilder};
use outcome::Result;
use pinc_peers::{connect, create, pinc_config, replicate, Node};
use regolith::sync::{Event, OnceCell};

const SDL: &str = "type Note { body: String }";

/// How long each step may take before the test gives up on it.
const STEP: Duration = Duration::from_secs(30);

/// A shutdown that waited out the pool's stop deadline (30 s) for a merge
/// takes at least this long; one that ended the merges is far quicker.
const QUICK: Duration = Duration::from_secs(15);

/// Defers every verdict on nothing, so no arrival re-drives the composite:
/// only the governance sweep judges it again.
#[derive(Default)]
struct DeferOnNothing {
    judged: Event,
}

#[async_trait]
impl MergeValidator for DeferOnNothing {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> std::result::Result<MergeVerdict, String> {
        self.judged.set();
        Ok(MergeVerdict::defer("held back", std::iter::empty::<Cid>()))
    }
}

/// What the merges of one path did in the hold.
#[derive(Default)]
struct Held {
    entered: Event,
    ended_open: Event,
    ended_closing: Event,
}

/// Never answers a verdict. When a merge waiting on it is dropped, records
/// whether its database had started to close by then. It holds the database
/// weakly: the database holds it.
///
/// Two merges can reach it on a restart: the governance sweep's, and the
/// replication loop's re-merge of the DAG it kept pending. They are told
/// apart by where they run: the replication merge runs on the pool as a
/// member of P2P's stop group, whose commit fence is then in place, and the
/// sweep's does not.
#[derive(Default)]
struct Hold {
    database: OnceCell<Weak<db::DB<storage::RegolithStore>>>,
    sweep: Held,
    replication: Held,
}

/// The verdict in progress; dropped with the merge that waits on it.
struct Pending<'hold> {
    database: &'hold OnceCell<Weak<db::DB<storage::RegolithStore>>>,
    path: &'hold Held,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let closing = self
            .database
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|database| database.is_closed());
        if closing {
            self.path.ended_closing.set();
        } else {
            self.path.ended_open.set();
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
        let path = match workers::CommitFence::current().fences() {
            true => &self.replication,
            false => &self.sweep,
        };
        let _pending = Pending {
            database: &self.database,
            path,
        };
        path.entered.set();
        std::future::pending().await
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
#[mantra_macros::req_test("defra.p2p.shutdown_sweeps")]
fn shutdown_ends_a_sweep_held_in_a_merge_before_the_store_closes() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let edge = edge::testing::edge();
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("receiver");

            // The receiver holds a replicated composite it deferred on
            // nothing: it stays unmerged across a restart.
            let author = NodeBuilder::default()
                .with_pinc(pinc_config())
                .build()
                .await?;
            author.add_collection(SDL).await?;
            let deferring = Arc::new(DeferOnNothing::default());
            let receiver = governed(&path, deferring.clone()).await?;
            receiver.add_collection(SDL).await?;
            connect(&author, &receiver).await?;
            create(&author, "Note", r#"body: "held""#).await?;
            replicate(&author, &receiver, &["Note"]).await?;
            edge.timeout(STEP, deferring.judged.wait())
                .await
                .expect("the receiver never judged the replicated composite");
            author.shutdown().await?;
            receiver.shutdown().await?;
            drop(receiver);

            // The restarted receiver's governance sweep re-drives the
            // composite at once, and its merge waits on a verdict that never
            // comes.
            let hold = Arc::new(Hold::default());
            let receiver = governed(&path, hold.clone()).await?;
            assert!(
                hold.database
                    .set(Arc::downgrade(receiver.database()))
                    .is_ok(),
                "the database is set once"
            );
            edge.timeout(STEP, hold.sweep.entered.wait())
                .await
                .expect("the governance sweep never re-drove the unmerged composite");

            let started = Instant::now();
            receiver.shutdown().await?;
            let took = started.elapsed();

            assert!(
                hold.sweep.ended_open.is_set() && !hold.sweep.ended_closing.is_set(),
                "the sweep's held merge ran on into the database's close (ended before it: {}, \
                 ended in it: {})",
                hold.sweep.ended_open.is_set(),
                hold.sweep.ended_closing.is_set()
            );
            assert!(
                !hold.replication.ended_closing.is_set(),
                "the replication loop's held merge ran on into the database's close"
            );
            assert!(
                took < QUICK,
                "shutdown took {took:?}, waiting out the pool's stop deadline for a merge"
            );
            Ok(())
        })
        .unwrap()
}
