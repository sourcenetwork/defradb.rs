//! Taking a pushed version in on a view-only peer (`defra.view.sync.admission`,
//! `proofs/tla/ViewPush.tla`'s `Arrive`, `Page` and `Admit`).
//!
//! A version pushed whole is admitted before its push is answered when this
//! node holds the headers its comparison needs: it goes into every live
//! generation of its definition, and the head choice decides what the group
//! serves (`defra.view.sync.merge.head_choice`). When headers are missing it
//! is staged with its items, so no answer waits for a peer, and is admitted
//! once the pusher, then every other connected peer, was asked for them
//! (`defra.view.sync.admission.ancestry_fetch`). A push is answered as taken
//! only once its version is admitted or staged. A version pushed
//! with its header alone is staged under a durable marker and its items are
//! fetched a page at a time, from the pusher first and then from any
//! connected peer serving it, each page recorded under the marker; it is
//! admitted only once every item is local (`defra.view.sync.admission.complete`).
//! A peer that now serves another version of the group has that version
//! staged instead. The staged version is dropped once its definition is
//! neither served nor built here, once it is held already, or once no peer
//! serves it. While the peer that pushed it directly, or a connected one,
//! cannot be reached, it is kept and asked for again after a backoff, across
//! restarts (`defra.view.sync.admission.staged_reclaim`), or at once when a
//! peer connects or the version is pushed again
//! (`proofs/tla/ViewFetchWake.tla`); a sender that only
//! broadcast it is not waited for (`proofs/tla/ViewStagedOwner.tla`). A drop
//! deletes a page of items per transaction and is finished after a restart;
//! one decided before the version was pushed again does nothing
//! (`proofs/tla/ViewStagedDrop.tla`).
//!
//! Everything here runs at the network edge; each database read and
//! transaction crosses to a database worker.

use std::hash::BuildHasher;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use cid::Cid;
use db::{TakenVersion, ViewSwitchDriver};
use defra_core::view_block::GroupHeader;
use defra_pinc::prolly_pull::Pull;
use defra_pinc::{MessageSigner, PincTransport};
use p2p::message::{ViewGroupRequest, ViewPullRequest, ViewRef};
use p2p::transport::PeerId;
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, OnceCell};
use telemetry::StagedDrop;
use views::sync::{
    Admitted, PushedBlocks, PushedVersion, ReceivedVersion, Staged, StagedMarker, Verdict,
};
use workers::Target;

use super::group::fetch_page;
use super::slots::FetchSlots;
use super::wait::FetchWait;
use crate::view_pull::{admission_target, view_pull_protocol, History, ViewPullExchange};
use crate::{P2PError, P2PResult};

/// The first backoff after a fetch round no peer could answer.
const FIRST_BACKOFF: Duration = Duration::from_millis(250);

/// The longest backoff between fetch rounds.
const MAX_BACKOFF: Duration = Duration::from_secs(600);

/// How long asking one peer for the headers an admission compares with takes
/// at most; past it the next peer is asked, and past the last one the version
/// is admitted without the rest (`OnMissing` = "Compete").
const ANCESTRY_LIMIT: Duration = Duration::from_secs(20);

/// How many bytes of headers one admission takes from one peer, and keeps: a
/// header of a Single view is about 200 bytes, so some 20,000 versions. With
/// one reply of up to 16 MiB past it for each version [`FetchSlots`] lets be fetched at once, the
/// history of pushed versions holds 320 MiB at most.
const HISTORY_BYTES: usize = 4 << 20;

/// Where a taken push goes, set once the peer's transport exists: a push
/// that arrives before it is not answered.
pub type IntakeCell = Arc<OnceCell<Arc<PushIntake>>>;

/// A new, unset intake cell.
pub fn intake_cell() -> IntakeCell {
    Arc::new(OnceCell::new())
}

/// Takes pushed versions in.
///
/// The intake holds the database weakly, as the database holds its switch
/// driver: the transport's handlers and the intake's fetches keep no node
/// alive past its close, and a fetch ends once the database is gone.
pub struct PushIntake {
    db: Weak<db::DB>,
    transport: PincTransport,
    signer: MessageSigner,
    edge: edge::Edge,
    switches: Arc<dyn ViewSwitchDriver>,
    fetches: HopscotchMap<Cid, Fetch, RandomState>,
    /// How many fetches run for each view, by its collection name.
    staged: HopscotchMap<String, Arc<AtomicUsize>, RandomState>,
    slots: FetchSlots,
}

/// A fetch that runs, by the header it fetches.
#[derive(Clone)]
struct Fetch {
    wait: Arc<FetchWait>,
}

/// The peer that sent `staged`, as its marker names it.
fn sender_of(staged: &Staged) -> Option<PeerId> {
    defra_pinc::parse_canonical_peer_id(&staged.marker.peer).ok()
}

/// What one round of asking peers for a staged version's next page did.
enum Round {
    /// The version changed: a page was recorded, it was admitted, or it was
    /// pushed again. Look at it again.
    Progress,
    /// Every peer asked answered, and none serves the version.
    Unserved,
    /// Some peer could not be reached: ask again later.
    Unreachable,
    /// The version is whole, but this node takes nothing of the view now. Its
    /// push was acknowledged and is not sent again, so it stays staged and is
    /// tried again later (`proofs/tla/ViewPageCheck.tla`).
    Refused,
}

impl PushIntake {
    /// An intake for `db`'s views over `transport`, signing as `signer`,
    /// running its fetches on `edge`, and waking `switches` when a push
    /// arrives under a definition a switch fills.
    pub fn new(
        db: &Arc<db::DB>,
        transport: PincTransport,
        signer: MessageSigner,
        edge: edge::Edge,
        switches: Arc<dyn ViewSwitchDriver>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db: Arc::downgrade(db),
            transport,
            signer,
            edge,
            switches,
            fetches: HopscotchMap::with_hasher(RandomState::new()),
            staged: HopscotchMap::with_hasher(RandomState::new()),
            slots: FetchSlots::new(),
        })
    }

    /// Resumes fetching every version staged before this start.
    pub async fn resume(self: &Arc<Self>) {
        let Ok(db) = self.db() else {
            return;
        };
        let markers = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_staged_markers().await
            })
            .await;
        match markers {
            Ok(markers) => {
                for (view, header, marker) in markers {
                    self.spawn_fetch(view, header, marker.collection);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "could not list the staged view versions to resume");
            }
        }
    }

    /// Ends the wait of every fetch, as a peer connected that may serve what
    /// it needs.
    pub fn peer_connected(&self) {
        for (_, fetch) in self.fetches.iter() {
            fetch.wait.end();
        }
    }

    /// Takes `version`, which `peer` sent, `direct` in a push it is answered
    /// about and otherwise in a broadcast, for the view `collection`
    /// (short ID `view`) and the gate took. `building` says its definition
    /// is the one a build or switch here fills. Returns whether it was
    /// admitted, held already, or staged to be admitted in the background;
    /// `false` when this node takes nothing of its definition any more. An
    /// error saved nothing.
    pub async fn take(
        self: &Arc<Self>,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: PushedVersion,
        building: bool,
        direct: bool,
    ) -> P2PResult<bool> {
        let header_cid = match &version {
            PushedVersion::Whole(version) => version.header_cid,
            PushedVersion::HeaderOnly { header_cid, .. } => *header_cid,
        };
        let taken = match version {
            PushedVersion::Whole(version) => {
                self.take_whole(peer, collection, view, version, direct)
                    .await?
            }
            PushedVersion::HeaderOnly { header_cid, header } => {
                self.stage(peer, collection, view, header_cid, header, direct)
                    .await?
            }
        };
        if taken != TakenVersion::Staged {
            if let Some(fetch) = self.fetches.get(&header_cid) {
                fetch.wait.end();
            }
        }
        if building {
            self.switches.switch_started(view);
        }
        Ok(taken != TakenVersion::NotTaken)
    }

    /// Admits a version pushed whole, or stages it and starts fetching the
    /// history it lacks.
    async fn take_whole(
        self: &Arc<Self>,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: ReceivedVersion,
        direct: bool,
    ) -> P2PResult<TakenVersion> {
        let header_cid = version.header_cid;
        let marker = StagedMarker {
            collection: collection.to_owned(),
            peer: peer.to_string(),
            direct,
            header: version.header_bytes.clone(),
        };
        let db = self.db()?;
        let taken = self
            .on_worker(admission_target(view), move || async move {
                db.take_pushed_version(view, version, marker).await
            })
            .await?;
        if taken == TakenVersion::Staged {
            self.spawn_fetch(view, header_cid, collection.to_owned());
        }
        Ok(taken)
    }

    /// Stages a version pushed with its header alone, and starts its fetch.
    async fn stage(
        self: &Arc<Self>,
        peer: &PeerId,
        collection: &str,
        view: u32,
        header_cid: Cid,
        header: GroupHeader,
        direct: bool,
    ) -> P2PResult<TakenVersion> {
        let header_bytes = header
            .encode()
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let marker = StagedMarker {
            collection: collection.to_owned(),
            peer: peer.to_string(),
            direct,
            header: header_bytes,
        };
        let db = self.db()?;
        let taken = self
            .on_worker(admission_target(view), move || async move {
                db.stage_view_version(view, header_cid, header, marker, Vec::new())
                    .await
            })
            .await?;
        if taken == TakenVersion::Staged {
            self.spawn_fetch(view, header_cid, collection.to_owned());
        }
        Ok(taken)
    }

    /// Starts the fetch of the staged version `header`, or ends the wait of
    /// the one that runs.
    fn spawn_fetch(self: &Arc<Self>, view: u32, header: Cid, collection: String) {
        let fetch = Fetch {
            wait: Arc::default(),
        };
        if let Some(running) = self.fetches.insert_if_absent(header, fetch.clone()) {
            running.wait.end();
            return;
        }
        let staged = self.staged_count(&collection);
        telemetry::set_view_staged(
            &collection,
            staged.fetch_add(1, Ordering::AcqRel) as u64 + 1,
        );
        let intake = Arc::clone(self);
        self.edge
            .spawn_service(async move {
                loop {
                    intake.fetch(view, header, &fetch.wait).await;
                    intake.fetches.remove(&header);
                    if !intake.is_staged(view, header).await
                        || intake
                            .fetches
                            .insert_if_absent(header, fetch.clone())
                            .is_some()
                    {
                        break;
                    }
                }
                let left = staged.fetch_sub(1, Ordering::AcqRel) - 1;
                telemetry::set_view_staged(&collection, left as u64);
            })
            .detach();
    }

    /// Whether the version `header` is staged: one staged again while its
    /// last fetch was ending found that fetch listed and started none.
    async fn is_staged(&self, view: u32, header: Cid) -> bool {
        self.staged_sender(view, header)
            .await
            .is_ok_and(|sender| sender.is_some())
    }

    /// What is staged of the version `header`, if anything.
    async fn staged(&self, view: u32, header: Cid) -> P2PResult<Option<Staged>> {
        let db = self.db()?;
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_staged(view, header).await
        })
        .await
    }

    /// The peer that brings in the version `header`, while it is staged.
    async fn staged_sender(&self, view: u32, header: Cid) -> P2PResult<Option<String>> {
        let db = self.db()?;
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_staged_sender(view, header).await
        })
        .await
    }

    /// Waits for the staged version `header`'s turn among its sender's
    /// (`proofs/tla/ViewFetchSlots.tla`); `None` once nothing of it is
    /// staged. Another peer may push it while it waits, so whenever `wait` is
    /// told of a push its sender is read again. Its items, which may be many,
    /// are not read until its turn.
    async fn turn(
        &self,
        view: u32,
        header: Cid,
        wait: &FetchWait,
    ) -> P2PResult<Option<impl Sized + '_>> {
        loop {
            let Some(sender) = self.staged_sender(view, header).await? else {
                return Ok(None);
            };
            let turn =
                futures_lite::future::or(async { Some(self.slots.turn(&sender).await) }, async {
                    wait.told().await;
                    None
                })
                .await;
            if turn.is_some() {
                return Ok(turn);
            }
        }
    }

    /// The count of the view `collection`'s staged versions: those whose
    /// fetch runs, as every staged version has one.
    fn staged_count(&self, collection: &str) -> Arc<AtomicUsize> {
        if let Some(count) = self.staged.get(collection) {
            return count;
        }
        let count = Arc::new(AtomicUsize::new(0));
        self.staged
            .insert_if_absent(collection.to_owned(), Arc::clone(&count))
            .unwrap_or(count)
    }

    /// Fetches the staged version `header` until it is admitted or dropped.
    async fn fetch(self: &Arc<Self>, view: u32, header: Cid, wait: &FetchWait) {
        let mut backoffs = 0u32;
        while self.db.strong_count() > 0 {
            let step = match self.turn(view, header, wait).await {
                Ok(Some(_turn)) => Box::pin(self.fetch_step(view, header)).await,
                Ok(None) => return,
                Err(error) => Err(error),
            };
            match step {
                Ok(Some(Round::Progress)) => backoffs = 0,
                Ok(None) => return,
                Ok(Some(Round::Unserved | Round::Unreachable | Round::Refused)) => {
                    self.backoff(&mut backoffs, wait).await
                }
                Err(error) => {
                    tracing::debug!(%header, %error, "a staged view version's fetch failed");
                    self.backoff(&mut backoffs, wait).await;
                }
            }
        }
    }

    /// One step of a staged version's fetch: `None` once nothing of it is
    /// staged, else what the step did, never [`Round::Unserved`].
    async fn fetch_step(self: &Arc<Self>, view: u32, header: Cid) -> P2PResult<Option<Round>> {
        let Some(staged) = self.staged(view, header).await? else {
            return Ok(None);
        };
        let db = self.db()?;
        if staged.is_dropping() {
            self.on_worker(admission_target(view), move || async move {
                db.finish_view_drop(view, header, &staged.marker.collection)
                    .await
            })
            .await?;
            return Ok(Some(Round::Progress));
        }
        let check = staged.clone();
        let held = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_staged_held(&check).await
            })
            .await?;
        match held {
            None => {
                return self
                    .drop_with(staged, false, StagedDrop::Definition)
                    .await
                    .map(Some);
            }
            Some(true) => {
                return self
                    .drop_with(staged, true, StagedDrop::Ancestor)
                    .await
                    .map(Some);
            }
            Some(false) => {}
        }
        if staged.is_whole() {
            let ancestors = self.ancestors(&staged).await;
            let db = self.db()?;
            let outcome = self
                .on_worker(admission_target(view), move || async move {
                    db.admit_view_staged(staged, ancestors).await
                })
                .await?;
            return Ok(match outcome {
                Some(Admitted::NoGeneration) => Some(Round::Refused),
                Some(Admitted::New | Admitted::Superseded) | None => Some(Round::Progress),
            });
        }
        match Box::pin(self.round(&staged)).await? {
            Round::Unserved => self
                .drop_with(staged, false, StagedDrop::Abandoned)
                .await
                .map(Some),
            round => Ok(Some(round)),
        }
    }

    /// The peers asked for a version: its sender, then every other connected
    /// one. A sender that pushed it directly is asked while it is away too, as
    /// it has not said that it no longer serves the version; one that only
    /// broadcast it is owed nothing (`ViewStagedOwner`'s `Waits`).
    async fn peers(&self, staged: &Staged) -> P2PResult<Vec<PeerId>> {
        let connected = p2p::P2PTransport::connected_peers(&self.transport)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let sender =
            sender_of(staged).filter(|sender| staged.marker.direct || connected.contains(sender));
        let others = connected
            .into_iter()
            .filter(|peer| Some(peer) != sender.as_ref())
            .collect::<Vec<_>>();
        Ok(sender.into_iter().chain(others).collect())
    }

    /// Asks the pusher, then every other connected peer, for the staged
    /// version's next page, until one serves it.
    async fn round(self: &Arc<Self>, staged: &Staged) -> P2PResult<Round> {
        let peers = self.peers(staged).await?;
        let pusher = sender_of(staged);
        let from = staged.next_index();
        let grouping_id = staged
            .header
            .grouping_id()
            .map_err(|error| P2PError::transport(error.to_string()))?
            .0;
        let view = ViewRef {
            collection: staged.marker.collection.clone(),
            definition: staged.header.view,
        };
        let mut unreachable = false;
        for peer in peers {
            let request = ViewGroupRequest::new(
                view.clone(),
                grouping_id.to_vec(),
                staged.header_cid,
                u64::from(from),
            );
            let page = match fetch_page(&self.transport, &self.signer, &peer, request).await {
                Ok(Some(page)) => page,
                Ok(None) => continue,
                Err(error) => {
                    tracing::debug!(%peer, header = %staged.header_cid, %error, "a view group fetch failed");
                    unreachable = true;
                    continue;
                }
            };
            if page.header != staged.header_cid {
                if Some(&peer) == pusher.as_ref() {
                    self.take_served(&peer, &view, staged, page.header).await;
                }
                continue;
            }
            let items = match views::sync::check_staged_page(
                &staged.header_cid,
                &staged.header,
                from,
                page.items,
            ) {
                Ok(items) if !items.is_empty() => items,
                Ok(_) => continue,
                Err(error) => {
                    tracing::warn!(%peer, header = %staged.header_cid, %error, "view items refused");
                    continue;
                }
            };
            let db = self.db()?;
            let (view, header) = (staged.view, staged.header_cid);
            self.on_worker(admission_target(view), move || async move {
                db.record_view_staged_items(view, header, items).await
            })
            .await?;
            return Ok(Round::Progress);
        }
        Ok(if unreachable {
            Round::Unreachable
        } else {
            Round::Unserved
        })
    }

    /// `peer` serves `served` for a group in place of the version pushed:
    /// it is taken instead, when this node serves or builds its definition.
    async fn take_served(
        self: &Arc<Self>,
        peer: &PeerId,
        pushed: &ViewRef,
        staged: &Staged,
        served: Cid,
    ) {
        let collection = pushed.collection.as_str();
        let header = match self.fetch_blocks(peer, pushed, vec![served]).await {
            Ok(mut headers) => headers.pop(),
            Err(error) => {
                tracing::debug!(%peer, %served, %error, "the header a peer serves was not fetched");
                None
            }
        };
        let Some((_, bytes)) = header else {
            return;
        };
        let Ok(header) = GroupHeader::accept(&bytes) else {
            return;
        };
        let Ok(db) = self.db() else {
            return;
        };
        let (collection_id, definition) = (collection.to_owned(), header.view);
        let blocks = PushedBlocks {
            header: bytes,
            items: Vec::new(),
            deferred: true,
        };
        let arrival = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_push_arrival(&collection_id, definition, blocks)
                    .await
            })
            .await;
        match arrival {
            Ok(arrival) if arrival.verdict == Verdict::Take => {
                if let Some(PushedVersion::HeaderOnly { header_cid, header }) = arrival.version {
                    if let Err(error) = self
                        .stage(
                            peer,
                            collection,
                            staged.view,
                            header_cid,
                            header,
                            staged.marker.direct,
                        )
                        .await
                    {
                        tracing::debug!(%peer, %served, %error, "the version a peer serves was not staged");
                    }
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(%peer, %served, %error, "the version a peer serves was not judged");
            }
        }
    }

    /// Drops `staged`, counting it under `case`, unless it was pushed again
    /// since it was read.
    async fn drop_with(
        &self,
        staged: Staged,
        keep_header: bool,
        case: StagedDrop,
    ) -> P2PResult<Round> {
        let db = self.db()?;
        let (view, header) = (staged.view, staged.header_cid);
        let dropped = self
            .on_worker(admission_target(view), move || async move {
                db.drop_view_staged(staged, keep_header).await
            })
            .await?;
        if dropped {
            tracing::debug!(%header, case = case.label(), "a staged view version was dropped");
            telemetry::record_view_staged_dropped(case);
        }
        Ok(Round::Progress)
    }

    /// The headers comparing `staged` with its group's heads needs that
    /// this node lacks, fetched from its sender and then, while any is still
    /// missing, from every other connected peer, within [`ANCESTRY_LIMIT`] and
    /// [`HISTORY_BYTES`] each; whatever no peer gave is left out.
    async fn ancestors(&self, staged: &Staged) -> Vec<(Cid, Vec<u8>)> {
        let mut history = History::new(
            self.db.clone(),
            staged.view,
            staged.header.view.to_string(),
            vec![(staged.header_cid, staged.header.clone())],
            HISTORY_BYTES,
        );
        if let Err(error) = self.fetch_history(staged, &mut history).await {
            tracing::debug!(header = %staged.header_cid, %error, "a view version's history was not fetched");
        }
        history.into_blocks()
    }

    async fn fetch_history(&self, staged: &Staged, history: &mut History) -> P2PResult<()> {
        if history.is_whole().await? {
            return Ok(());
        }
        let collection = staged.marker.collection.as_str();
        let shape = self.shape(collection).await?;
        let peers = match self.peers(staged).await {
            Ok(peers) => peers,
            Err(error) => {
                tracing::debug!(%error, "the connected peers could not be listed");
                sender_of(staged).into_iter().collect()
            }
        };
        for peer in &peers {
            let ask = async {
                let mut pull = self.open_pull(peer, collection, staged.header.view).await?;
                history.fetch_from(peer, &mut pull, &shape).await?;
                pull.finish().await?;
                Ok::<_, P2PError>(())
            };
            match self.edge.timeout(ANCESTRY_LIMIT, ask).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::debug!(%peer, header = %staged.header_cid, %error, "a view version's history was fetched in part");
                }
                Err(_) => {
                    tracing::debug!(%peer, header = %staged.header_cid, "a view version's history was not fetched in time");
                }
            }
            if history.is_full() || history.is_whole().await? {
                break;
            }
        }
        Ok(())
    }

    /// The blocks `cids` names, as `peer` serves them on a pull's stream of
    /// `view`: the view blocks of the definition it serves.
    async fn fetch_blocks(
        &self,
        peer: &PeerId,
        view: &ViewRef,
        cids: Vec<Cid>,
    ) -> P2PResult<Vec<(Cid, Vec<u8>)>> {
        let mut pull = self
            .open_pull(peer, &view.collection, view.definition)
            .await?;
        let got = pull.fetch_blocks(cids).await?;
        pull.finish().await?;
        Ok(got)
    }

    async fn open_pull(&self, peer: &PeerId, collection: &str, definition: Cid) -> P2PResult<Pull> {
        let request = ViewPullRequest::new(ViewRef {
            collection: collection.to_owned(),
            definition,
        });
        let (_, pull) = Pull::open::<ViewPullExchange>(
            &self.transport,
            peer,
            Vec::new(),
            &view_pull_protocol(),
            &self.signer,
            request,
        )
        .await?;
        Ok(pull)
    }

    /// The group shape of the active definition of the view whose collection
    /// ID is `collection`.
    async fn shape(&self, collection: &str) -> P2PResult<defra_core::view_block::GroupShape> {
        let db = self.db()?;
        let collection = collection.to_owned();
        self.on_worker(Target::LeastLoaded, move || async move {
            db.view_group_shape(&collection).await
        })
        .await?
        .ok_or_else(|| P2PError::transport("the view is not held here"))
    }

    /// Waits a jittered backoff, doubling from [`FIRST_BACKOFF`] up to
    /// [`MAX_BACKOFF`].
    async fn backoff(&self, backoffs: &mut u32, wait: &FetchWait) {
        let doubled = FIRST_BACKOFF.saturating_mul(1 << (*backoffs).min(16));
        let base = doubled.min(MAX_BACKOFF);
        *backoffs = backoffs.saturating_add(1);
        let jitter = RandomState::new().hash_one(*backoffs) % 1000;
        let delay = (base / 2 + base.mul_f64(jitter as f64 / 2000.0)).min(MAX_BACKOFF);
        if wait.wait(self.edge.sleep(delay)).await {
            *backoffs = 0;
        }
    }

    /// Runs `make`'s database call on a worker.
    async fn on_worker<T, F, Fut>(&self, target: Target, make: F) -> P2PResult<T>
    where
        F: workers::TaskFactory<Future = Fut> + Send + 'static,
        Fut: std::future::Future<Output = db::Result<T>> + 'static,
        T: Send + 'static,
    {
        let pool = self.db()?.pool().cloned();
        Ok(workers::run_on(pool.as_ref(), target, make).await??)
    }

    /// The database, while it is open.
    fn db(&self) -> P2PResult<Arc<db::DB>> {
        self.db
            .upgrade()
            .ok_or_else(|| P2PError::transport("the database is closed"))
    }
}
