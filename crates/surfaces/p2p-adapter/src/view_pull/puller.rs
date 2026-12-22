//! The requester: `SyncDocuments` naming a view pulls its output from the
//! connected peers that serve the definition this node serves or builds
//! (`defra.view.sync.pull.sync_documents`), one peer at a time until a pull
//! completes. A pull walks the peer's view-level tree against this node's,
//! a page of differences at a time; for each page it fetches the view items
//! and group headers the peer's entries name (those this node already holds
//! are read locally), assembles and checks whole versions, fetches the
//! headers their comparison needs, missing history first, and admits them
//! (`defra.view.sync.admission`).

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use cid::Cid;
use db::{LocalTree, PulledView};
use defra_core::view_block::GroupHeader;
use defra_pinc::prolly_pull::{Pull, PullWalk};
use defra_pinc::{MessageSigner, PincTransport};
use p2p::message::{ViewPullRequest, ViewRef};
use p2p::transport::PeerId;
use prolly::MemStore;
use views::sync::{check_ancestor, Admitted, Assembly, ReceivedVersion};
use workers::Target;

use super::{view_pull_protocol, ViewPullExchange};
use crate::{P2PError, P2PResult};

/// How many differences one step of the walk hands over.
const WALK_PAGE: NonZeroUsize = NonZeroUsize::new(256).expect("256 is not zero");

/// How many of the peer's nodes the walk holds beyond its open path.
const WALK_FRONTIER: NonZeroUsize = NonZeroUsize::new(64).expect("64 is not zero");

/// The most rounds of header fetches one batch's comparison takes: each
/// round fetches the headers the last one showed missing, one level of
/// history further down.
const MAX_ANCESTRY_ROUNDS: usize = 64;

/// How long a call waits before asking its peers again once none of them
/// completed a pull.
const RETRY_DELAY: Duration = Duration::from_millis(250);

/// What one pull from one peer did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerPull {
    /// Whether the peer served a definition this node serves or builds.
    pub served: bool,
    /// Whether every entry of the peer's answer was admitted or superseded.
    pub complete: bool,
    /// How many versions became heads.
    pub admitted: usize,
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

    /// `SyncDocuments` naming the view `view`: pulls from `peers` in turn,
    /// round after round, until one pull completes, within `timeout`. A call
    /// whose time runs out keeps what it admitted, and fails only if it
    /// admitted nothing (`defra.view.sync.pull.sync_documents`).
    pub async fn sync(
        &self,
        view: &PulledView,
        name: &str,
        doc_ids: &[String],
        peers: Vec<PeerId>,
        timeout: Duration,
    ) -> P2PResult<()> {
        if !doc_ids.is_empty() {
            return Err(P2PError::invalid_input(format!(
                "view {name} is synced whole: SyncDocuments takes no docIDs for a view"
            )));
        }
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
                match p2p::rt::time::timeout(remaining, self.pull_from(peer, view)).await {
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
    /// definition it answers with, if this node serves or builds it.
    pub async fn pull_from(&self, peer: &PeerId, view: &PulledView) -> P2PResult<PeerPull> {
        let definition = view
            .serving
            .as_ref()
            .or(view.building.as_ref())
            .and_then(|definition| Cid::try_from(definition.as_str()).ok());
        let Some(definition) = definition else {
            return Ok(PeerPull::default());
        };
        let request = ViewPullRequest::new(ViewRef {
            collection: view.collection_id.clone(),
            definition,
        });
        let (answer, pull) = Pull::open::<ViewPullExchange>(
            &self.transport,
            peer,
            Vec::new(),
            &view_pull_protocol(),
            &self.signer,
            request,
        )
        .await?;
        let Some(served) = answer.served() else {
            pull.finish().await?;
            return Ok(PeerPull::default());
        };
        let Some(local) = self.local(view.view, served.view).await? else {
            pull.finish().await?;
            return Ok(PeerPull::default());
        };
        let LocalTree { tree, nodes, .. } = local;
        let walk = pull.walk(&nodes, &tree, WALK_FRONTIER).await?;
        let mut run = Run {
            puller: self,
            peer,
            view: view.view,
            definition: served.view,
            walk,
            assembly: Assembly::new(served.view, view.shape.clone()),
            result: PeerPull {
                served: true,
                complete: true,
                admitted: 0,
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
        for (cid, refusal) in assembly.finish() {
            tracing::warn!(%peer, %cid, reason = %refusal, "view block refused");
            result.complete = false;
        }
        Ok(result)
    }

    async fn local(&self, view: u32, definition: Cid) -> P2PResult<Option<LocalTree>> {
        let db = Arc::clone(&self.db);
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_pull_local(view, definition.to_string()).await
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

/// One pull's walk, from its first page of differences to its last.
struct Run<'pull> {
    puller: &'pull ViewPuller,
    peer: &'pull PeerId,
    view: u32,
    definition: Cid,
    walk: PullWalk<'pull, MemStore>,
    assembly: Assembly,
    result: PeerPull,
}

impl Run<'_> {
    async fn walk(&mut self) -> P2PResult<()> {
        loop {
            let mut differences = Vec::new();
            let done = self.walk.next(&mut differences, WALK_PAGE).await?;
            let wanted = self.assembly.entries(&differences);
            let headers = self.fetch(wanted).await?;
            let more = self.fetch(headers).await?;
            if !more.is_empty() {
                self.fetch(more).await?;
            }
            let versions = self.assembly.complete();
            if !versions.is_empty() {
                Box::pin(self.admit(versions)).await?;
            }
            if done {
                return Ok(());
            }
        }
    }

    /// Fetches `cids` into the assembly, reading those this node holds
    /// locally, and returns the headers the items name that are still
    /// wanted.
    async fn fetch(&mut self, cids: Vec<Cid>) -> P2PResult<Vec<Cid>> {
        if cids.is_empty() {
            return Ok(Vec::new());
        }
        let mut blocks = self.local_blocks(cids.clone()).await?;
        let missing: Vec<Cid> = cids
            .into_iter()
            .filter(|cid| !blocks.iter().any(|(held, _)| held == cid))
            .collect();
        if !missing.is_empty() {
            blocks.extend(self.walk.fetch_blocks(missing).await?);
        }
        Ok(self.assembly.blocks(blocks))
    }

    async fn local_blocks(&self, cids: Vec<Cid>) -> P2PResult<Vec<(Cid, Vec<u8>)>> {
        let db = Arc::clone(&self.puller.db);
        let definition = self.definition;
        let asked = cids.clone();
        let found = self
            .puller
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_blocks(definition, asked).await
            })
            .await?;
        Ok(cids
            .into_iter()
            .zip(found)
            .filter_map(|(cid, bytes)| Some((cid, bytes?)))
            .collect())
    }

    /// Fetches the headers comparing `versions` needs, round by round, then
    /// admits them in one transaction.
    async fn admit(&mut self, versions: Vec<ReceivedVersion>) -> P2PResult<()> {
        let versions = Arc::new(versions);
        let shape = versions
            .first()
            .map(|_| self.shape())
            .unwrap_or(defra_core::view_block::GroupShape::Source);
        let mut fetched: Vec<(Cid, Vec<u8>)> = Vec::new();
        let mut headers: Vec<(Cid, GroupHeader)> = Vec::new();
        let mut unavailable = BTreeSet::new();
        let mut compared = false;
        for _ in 0..MAX_ANCESTRY_ROUNDS {
            let missing: Vec<Cid> = self
                .missing(Arc::clone(&versions), Arc::new(headers.clone()))
                .await?
                .into_iter()
                .filter(|cid| !unavailable.contains(&cid.to_bytes()))
                .collect();
            if missing.is_empty() {
                compared = true;
                break;
            }
            let got = self.walk.fetch_blocks(missing.clone()).await?;
            for cid in missing {
                let header = got
                    .iter()
                    .find(|(held, _)| *held == cid)
                    .map(|(_, bytes)| (bytes, check_ancestor(&cid, bytes, &shape)));
                match header {
                    Some((bytes, Ok(header))) => {
                        fetched.push((cid, bytes.clone()));
                        headers.push((cid, header));
                    }
                    Some((_, Err(refusal))) => {
                        tracing::warn!(peer = %self.peer, %cid, reason = %refusal, "view header refused");
                        unavailable.insert(cid.to_bytes());
                    }
                    None => {
                        unavailable.insert(cid.to_bytes());
                    }
                }
            }
        }
        if !compared || !unavailable.is_empty() {
            // The versions are admitted without the history this peer did not
            // give, so the call asks its other peers too
            // (`defra.view.sync.admission.ancestry_fetch`).
            self.result.complete = false;
        }
        let db = Arc::clone(&self.puller.db);
        let (view, definition) = (self.view, self.definition.to_string());
        let target = Target::Key(u64::from(self.view).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let fetched = Arc::new(fetched);
        let outcomes = self
            .puller
            .on_worker(target, move || async move {
                db.admit_view_versions(view, definition, versions, fetched)
                    .await
            })
            .await?;
        for outcome in outcomes {
            match outcome {
                Admitted::New => self.result.admitted += 1,
                Admitted::Superseded => {}
                Admitted::NoGeneration => self.result.complete = false,
            }
        }
        Ok(())
    }

    async fn missing(
        &self,
        versions: Arc<Vec<ReceivedVersion>>,
        headers: Arc<Vec<(Cid, GroupHeader)>>,
    ) -> P2PResult<Vec<Cid>> {
        let db = Arc::clone(&self.puller.db);
        let (view, definition) = (self.view, self.definition.to_string());
        self.puller
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_missing_ancestors(view, definition, versions, headers)
                    .await
            })
            .await
    }

    fn shape(&self) -> defra_core::view_block::GroupShape {
        self.assembly.shape().clone()
    }
}
