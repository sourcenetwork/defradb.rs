//! The requester: `SyncDocuments` naming a view pulls its output from the
//! connected peers that serve the definition this node serves or builds
//! (`defra.view.sync.pull.sync_documents`), one peer at a time until a pull
//! completes. A pull walks the peer's view-level tree against this node's,
//! a page of differences at a time; for each page it fetches the view items
//! and group headers the peer's entries name (those this node already holds
//! are read locally), assembles and checks whole versions, fetches the
//! headers their comparison needs, missing history first, and admits them
//! (`defra.view.sync.admission`).

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use cid::Cid;
use db::{LocalTree, PulledView, RunningSwitch};
use defra_core::view_block::GroupShape;
use defra_pinc::prolly_pull::{Pull, PullWalk};
use defra_pinc::{MessageSigner, PincTransport};
use p2p::message::{ViewPullAnswer, ViewPullRequest, ViewRef};
use p2p::transport::PeerId;
use prolly::{Hash, MemStore};
use views::sync::{Admitted, Assembly, ReceivedVersion};
use workers::Target;

use super::{view_pull_protocol, History, ViewPullExchange};
use crate::{P2PError, P2PResult};

/// How many differences one step of the walk hands over.
const WALK_PAGE: NonZeroUsize = NonZeroUsize::new(256).expect("256 is not zero");

/// The bytes of blocks a pull takes before it puts them together and admits
/// the versions that became whole: it holds at most this, one more reply, and
/// the one version the walk is in (`proofs/lean/ViewPullWindow.lean`).
const BATCH_BYTES: usize = 64 << 20;

/// How many of the peer's nodes the walk holds beyond its open path.
const WALK_FRONTIER: NonZeroUsize = NonZeroUsize::new(64).expect("64 is not zero");

/// How long another peer has to give the history the answering one lacks, at
/// most, and never past half of the time the pull itself has: a peer that does
/// not answer keeps no version from being admitted.
const HISTORY_LIMIT: Duration = Duration::from_secs(20);

/// How long a call waits before asking its peers again once none of them
/// completed a pull.
const RETRY_DELAY: Duration = Duration::from_millis(250);

/// How many of a pull's refusals are logged one by one.
const LOGGED_REFUSALS: usize = 16;

/// What one pull from one peer did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerPull {
    /// Whether the peer served a definition this node serves or builds.
    pub served: bool,
    /// Whether every entry of the peer's answer was admitted or superseded,
    /// history that no connected peer has left out
    /// (`defra.view.sync.admission.ancestry_fetch`).
    pub complete: bool,
    /// How many versions became heads.
    pub admitted: usize,
    /// The entry count the peer's answer carried.
    pub count: u64,
    /// How many of the answer's entries that differed from this node's
    /// tree were admitted or superseded.
    pub settled: u64,
    /// The first block of the answer refused as invalid, if one was.
    pub invalid: Option<Cid>,
}

/// Where one pull goes on this node: a definition it serves or builds, or
/// the generation a switch fills.
enum PullInto<'pull> {
    View(&'pull PulledView),
    Switch(&'pull RunningSwitch),
}

/// Pulls views from peers over pinc.
pub struct ViewPuller {
    db: Arc<db::DB>,
    transport: PincTransport,
    signer: MessageSigner,
}

impl ViewPuller {
    /// A puller for `db`'s views, over `transport`, signing as `signer`.
    pub fn new(db: Arc<db::DB>, transport: PincTransport, signer: MessageSigner) -> Self {
        Self {
            db,
            transport,
            signer,
        }
    }

    /// The view `name` names, if it names one.
    pub async fn view(&self, name: &str) -> P2PResult<Option<PulledView>> {
        let db = Arc::clone(&self.db);
        let name = name.to_owned();
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_to_pull(&name).await
        })
        .await
    }

    /// `SyncDocuments` naming the view `view`, whose docIDs its caller
    /// refused first (`refuse_doc_ids`): pulls from `peers` in turn, round
    /// after round, until one pull completes, within `timeout`. A call whose
    /// time runs out keeps what it admitted, and fails only if it admitted
    /// nothing (`defra.view.sync.pull.sync_documents`).
    pub async fn sync(
        &self,
        view: &PulledView,
        name: &str,
        peers: Vec<PeerId>,
        timeout: Duration,
    ) -> P2PResult<()> {
        if peers.is_empty() {
            return Err(P2PError::transport("no connected peers to sync with"));
        }
        let deadline = web_time::Instant::now() + timeout;
        let mut admitted = 0;
        'rounds: loop {
            for peer in &peers {
                let remaining = deadline.saturating_duration_since(web_time::Instant::now());
                if remaining.is_zero() {
                    break 'rounds;
                }
                match p2p::rt::time::timeout(remaining, self.pull_from(peer, view, remaining)).await
                {
                    Ok(Ok(pull)) => {
                        admitted += pull.admitted;
                        if pull.complete {
                            return Ok(());
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::debug!(%peer, view = name, %error, "view pull from peer failed");
                    }
                    Err(_) => break 'rounds,
                }
            }
            let remaining = deadline.saturating_duration_since(web_time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            p2p::rt::time::sleep(RETRY_DELAY.min(remaining)).await;
        }
        if admitted > 0 {
            return Ok(());
        }
        Err(P2PError::transport("timeout while syncing doc"))
    }

    /// One pull of `view` from `peer`, into the generations of the
    /// definition it answers with, if this node serves or builds it. The
    /// caller ends it after `limit`.
    pub async fn pull_from(
        &self,
        peer: &PeerId,
        view: &PulledView,
        limit: Duration,
    ) -> P2PResult<PeerPull> {
        Box::pin(self.pull(peer, PullInto::View(view), limit)).await
    }

    /// One attempt of `switch`'s full pull from `peer`
    /// (`defra.view.sync.view_only.switch`): only an answer for the
    /// definition it switches to is taken, compared with the switch's own
    /// generation, and the switch's status counts the answer's entries as
    /// they are admitted (`defra.view.sync.view_only.switch_status`). The
    /// caller ends it after `limit`.
    pub async fn pull_switch(
        &self,
        peer: &PeerId,
        switch: &RunningSwitch,
        limit: Duration,
    ) -> P2PResult<PeerPull> {
        Box::pin(self.pull(peer, PullInto::Switch(switch), limit)).await
    }

    async fn pull(
        &self,
        peer: &PeerId,
        into: PullInto<'_>,
        limit: Duration,
    ) -> P2PResult<PeerPull> {
        let history_until = web_time::Instant::now() + limit / 2;
        let (view, collection, definition, shape) = match &into {
            PullInto::View(view) => (
                view.view,
                view.collection_id.clone(),
                view.serving.as_ref().or(view.building.as_ref()),
                view.shape.clone(),
            ),
            PullInto::Switch(switch) => (
                switch.view,
                switch.collection_id.clone(),
                Some(&switch.definition),
                switch.shape.clone(),
            ),
        };
        let definition = definition.and_then(|definition| Cid::try_from(definition.as_str()).ok());
        let Some(definition) = definition else {
            return Ok(PeerPull::default());
        };
        let (answer, pull) = self.open(peer, &collection, definition).await?;
        let Some(served) = answer.served() else {
            pull.finish().await?;
            return Ok(PeerPull::default());
        };
        let remote = pull.offered().flatten();
        let local = match &into {
            PullInto::View(_) => self.local(view, served.view, remote).await?,
            PullInto::Switch(switch) if served.view == definition => {
                self.switch_local((*switch).clone(), remote).await?
            }
            PullInto::Switch(_) => None,
        };
        let Some(local) = local else {
            pull.finish().await?;
            return Ok(PeerPull::default());
        };
        let LocalTree { tree, nodes, .. } = local;
        if let (PullInto::Switch(switch), 1..) = (&into, served.count) {
            // The peer answered, so the switch is no longer waiting for one.
            let reason = views::switch_status::pulling(&switch.definition, 0, served.count);
            self.set_switch_status((*switch).clone(), reason, served.count)
                .await?;
        }
        let walk = pull.walk(&nodes, &tree, WALK_FRONTIER).await?;
        let switch = match into {
            PullInto::Switch(switch) => Some(switch),
            PullInto::View(_) => None,
        };
        let mut run = Run {
            puller: self,
            peer,
            view,
            collection,
            definition: served.view,
            others: None,
            history_until,
            walk,
            assembly: Assembly::new(served.view, shape),
            switch,
            result: PeerPull {
                served: true,
                complete: true,
                count: served.count,
                ..PeerPull::default()
            },
        };
        Box::pin(run.walk()).await?;
        let Run {
            walk,
            assembly,
            mut result,
            ..
        } = run;
        walk.finish().await?;
        let refused = assembly.finish();
        for (cid, refusal) in refused.iter().take(LOGGED_REFUSALS) {
            tracing::warn!(%peer, %cid, reason = %refusal, "view block refused");
        }
        if refused.len() > LOGGED_REFUSALS {
            tracing::warn!(%peer, refused = refused.len(), "more of a peer's view blocks were refused than are logged");
        }
        if let Some((cid, _)) = refused.first() {
            result.complete = false;
            result.invalid = Some(*cid);
        }
        Ok(result)
    }

    /// Opens a pull of `definition` of the view `collection` from `peer`.
    async fn open(
        &self,
        peer: &PeerId,
        collection: &str,
        definition: Cid,
    ) -> P2PResult<(ViewPullAnswer, Pull)> {
        let request = ViewPullRequest::new(ViewRef {
            collection: collection.to_owned(),
            definition,
        });
        Ok(Pull::open::<ViewPullExchange>(
            &self.transport,
            peer,
            Vec::new(),
            &view_pull_protocol(),
            &self.signer,
            request,
        )
        .await?)
    }

    async fn switch_local(
        &self,
        switch: RunningSwitch,
        remote: Option<Hash>,
    ) -> P2PResult<Option<LocalTree>> {
        let db = Arc::clone(&self.db);
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_switch_local(&switch, remote).await
        })
        .await
    }

    /// Lists `switch` with `reason` and `pending`.
    pub(crate) async fn set_switch_status(
        &self,
        switch: RunningSwitch,
        reason: String,
        pending: u64,
    ) -> P2PResult<()> {
        let db = Arc::clone(&self.db);
        let target = admission_target(switch.view);
        self.on_worker(target, move || async move {
            db.set_view_switch_status(switch, reason, pending).await
        })
        .await
    }

    /// Why this node's definitions let `switch` pull nothing, if they do.
    pub(crate) async fn switch_refusal(
        &self,
        switch: RunningSwitch,
    ) -> P2PResult<Option<views::eligibility::SyncRefusal>> {
        let db = Arc::clone(&self.db);
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_switch_refusal(&switch).await
        })
        .await
    }

    /// The switch that runs for the view `view`, if one does.
    pub(crate) async fn running_switch(&self, view: u32) -> P2PResult<Option<RunningSwitch>> {
        let db = Arc::clone(&self.db);
        self.on_worker(Target::LeastLoaded, move || async move {
            db.running_view_switch(view).await
        })
        .await
    }

    /// Completes `switch`; `false` when it no longer runs.
    pub(crate) async fn complete_switch(&self, switch: RunningSwitch) -> P2PResult<bool> {
        let db = Arc::clone(&self.db);
        let target = admission_target(switch.view);
        self.on_worker(target, move || async move {
            db.complete_view_switch(switch).await
        })
        .await
    }

    /// The peers this node is connected to.
    pub(crate) async fn connected_peers(&self) -> P2PResult<Vec<PeerId>> {
        p2p::P2PTransport::connected_peers(&self.transport)
            .await
            .map_err(|error| P2PError::transport(format!("failed to get connected peers: {error}")))
    }

    async fn local(
        &self,
        view: u32,
        definition: Cid,
        remote: Option<Hash>,
    ) -> P2PResult<Option<LocalTree>> {
        let db = Arc::clone(&self.db);
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_pull_local(view, definition.to_string(), remote)
                .await
        })
        .await
    }

    /// Runs `make`'s database call on a worker.
    async fn on_worker<T, F, Fut>(&self, target: Target, make: F) -> P2PResult<T>
    where
        F: workers::TaskFactory<Future = Fut> + Send + 'static,
        Fut: std::future::Future<Output = db::Result<T>> + 'static,
        T: Send + 'static,
    {
        let pool = self.db.pool().cloned();
        Ok(workers::run_on(pool.as_ref(), target, make).await??)
    }
}

/// The worker a view's admissions and switch transactions run on.
pub(crate) fn admission_target(view: u32) -> Target {
    Target::Key(u64::from(view).wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// Refuses a `SyncDocuments` naming the view `name` with docIDs: a view is
/// synced whole. The first of its errors, before the view listing's `Sync`
/// reason and before the view being maintained here
/// (`ViewEligibilityRule`'s `syncDocumentsError`).
pub fn refuse_doc_ids(name: &str, doc_ids: &[String]) -> P2PResult<()> {
    if doc_ids.is_empty() {
        return Ok(());
    }
    Err(P2PError::invalid_input(format!(
        "view {name} is synced whole: SyncDocuments takes no docIDs for a view"
    )))
}

/// What one batch of a pull brought.
struct Batch {
    /// The blocks, those this node held included.
    blocks: Vec<(Cid, Vec<u8>)>,
    /// The blocks the peer was asked for and did not send.
    not_sent: Vec<Cid>,
}

/// One pull's walk, from its first page of differences to its last.
struct Run<'pull> {
    puller: &'pull ViewPuller,
    peer: &'pull PeerId,
    view: u32,
    collection: String,
    definition: Cid,
    /// The other connected peers, once their history was needed, without
    /// those that failed to give any.
    others: Option<Vec<PeerId>>,
    /// When no other peer is asked for history any more.
    history_until: web_time::Instant,
    walk: PullWalk<'pull, MemStore>,
    assembly: Assembly,
    switch: Option<&'pull RunningSwitch>,
    result: PeerPull,
}

impl Run<'_> {
    async fn walk(&mut self) -> P2PResult<()> {
        loop {
            let mut differences = Vec::new();
            let done = self.walk.next(&mut differences, WALK_PAGE).await?;
            let mut wanted = VecDeque::from(self.assembly.entries(&differences));
            while !wanted.is_empty() {
                let Batch { blocks, not_sent } = self.batch(&mut wanted).await?;
                // The headers the items name come next, so a version is whole
                // and leaves as soon as its items are here.
                for header in self.assembly.blocks(blocks).into_iter().rev() {
                    wanted.push_front(header);
                }
                self.assembly.not_sent(&not_sent);
                let versions = self.assembly.complete();
                if !versions.is_empty() {
                    Box::pin(self.admit(versions)).await?;
                }
                if self.assembly.refused_too_much() {
                    return Ok(());
                }
            }
            self.assembly.pass();
            if done {
                return Ok(());
            }
        }
    }

    /// Takes blocks from the front of `wanted`, up to [`BATCH_BYTES`],
    /// reading those this node holds locally.
    async fn batch(&mut self, wanted: &mut VecDeque<Cid>) -> P2PResult<Batch> {
        let asked: Vec<Cid> = wanted.iter().take(WALK_PAGE.get()).copied().collect();
        let found = self.local_blocks(asked).await?;
        let mut blocks = Vec::with_capacity(found.len());
        let mut missing = VecDeque::new();
        let mut held = 0;
        for bytes in found {
            let Some(cid) = wanted.pop_front() else {
                break;
            };
            match bytes {
                Some(bytes) => {
                    held += bytes.len();
                    blocks.push((cid, bytes));
                }
                None => missing.push_back(cid),
            }
        }
        let limit = BATCH_BYTES.saturating_sub(held);
        let mut not_sent: Vec<Cid> = missing.iter().copied().collect();
        let sent = self.walk.fetch_within(&mut missing, limit).await?;
        // The peer answers in the order asked, so what it was asked for and
        // did not send is what `sent` skips.
        not_sent.truncate(not_sent.len() - missing.len());
        let mut came = sent.iter().map(|(cid, _)| cid).peekable();
        not_sent.retain(|cid| came.next_if_eq(&cid).is_none());
        blocks.extend(sent);
        for cid in missing.into_iter().rev() {
            wanted.push_front(cid);
        }
        Ok(Batch { blocks, not_sent })
    }

    /// The blocks `cids` names that this node holds, in order, until they
    /// reach [`BATCH_BYTES`].
    async fn local_blocks(&self, cids: Vec<Cid>) -> P2PResult<Vec<Option<Vec<u8>>>> {
        let db = Arc::clone(&self.puller.db);
        let definition = self.definition;
        self.puller
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_blocks(definition, cids, BATCH_BYTES).await
            })
            .await
    }

    /// Fetches the headers comparing `versions` needs, from this peer and
    /// then from the others, and admits the versions in one transaction, with
    /// or without the history nobody gave.
    async fn admit(&mut self, versions: Vec<ReceivedVersion>) -> P2PResult<()> {
        let mut history = History::new(
            Arc::downgrade(&self.puller.db),
            self.view,
            self.definition.to_string(),
            versions
                .iter()
                .map(|version| (version.header_cid, version.header.clone()))
                .collect(),
            BATCH_BYTES,
        );
        let shape = self.assembly.shape().clone();
        history
            .fetch_from(self.peer, &mut self.walk, &shape)
            .await?;
        self.ask_others(&mut history, &shape).await?;
        let versions = Arc::new(versions);
        let fetched = Arc::new(history.into_blocks());
        let db = Arc::clone(&self.puller.db);
        let (view, definition) = (self.view, self.definition.to_string());
        let target = admission_target(self.view);
        let outcomes = self
            .puller
            .on_worker(target, move || async move {
                db.admit_view_versions(view, definition, versions, fetched)
                    .await
            })
            .await?;
        for outcome in outcomes {
            match outcome {
                Admitted::New => {
                    self.result.admitted += 1;
                    self.result.settled += 1;
                }
                Admitted::Superseded => self.result.settled += 1,
                Admitted::NoGeneration => self.result.complete = false,
            }
        }
        if let Some(switch) = self.switch {
            let PeerPull { count, settled, .. } = self.result;
            let settled = settled.min(count);
            let reason = views::switch_status::pulling(&switch.definition, settled, count);
            self.puller
                .set_switch_status(switch.clone(), reason, count - settled)
                .await?;
        }
        Ok(())
    }

    /// Asks the other connected peers in turn for the history this one did
    /// not give, until none is missing, every one was asked, or the pull's
    /// time for it is over (`defra.view.sync.admission.ancestry_fetch`).
    async fn ask_others(&mut self, history: &mut History, shape: &GroupShape) -> P2PResult<()> {
        if history.is_whole().await? {
            return Ok(());
        }
        let others = match self.others.take() {
            Some(others) => others,
            None => {
                let mut others = self.puller.connected_peers().await?;
                others.retain(|peer| peer != self.peer);
                others
            }
        };
        let mut serving = Vec::with_capacity(others.len());
        for peer in others {
            let left = self
                .history_until
                .saturating_duration_since(web_time::Instant::now());
            if left.is_zero() || history.is_full() || history.is_whole().await? {
                serving.push(peer);
                continue;
            }
            let ask = async {
                let (_, mut pull) = self
                    .puller
                    .open(&peer, &self.collection, self.definition)
                    .await?;
                history.fetch_from(&peer, &mut pull, shape).await?;
                pull.finish().await?;
                Ok::<_, P2PError>(())
            };
            match p2p::rt::time::timeout(left.min(HISTORY_LIMIT), ask).await {
                Ok(Ok(())) => serving.push(peer),
                Ok(Err(error)) => {
                    tracing::debug!(%peer, view = self.view, %error, "a peer gave no view history");
                }
                Err(_) => {
                    tracing::debug!(%peer, view = self.view, "a peer gave no view history in time");
                }
            }
        }
        self.others = Some(serving);
        Ok(())
    }
}
