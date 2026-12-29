//! Taking a pushed version in on a view-only peer (`defra.view.sync.admission`,
//! `proofs/tla/ViewPush.tla`'s `Arrive`, `Page` and `Admit`).
//!
//! A version pushed whole is admitted as a pulled one is: the headers its
//! comparison needs are fetched from the pusher first, then it goes into
//! every live generation of its definition, and the head choice decides what
//! the group serves (`defra.view.sync.merge.head_choice`). A version pushed
//! with its header alone is staged under a durable marker and its items are
//! fetched a page at a time, from the pusher first and then from any
//! connected peer serving it, each page recorded under the marker; it is
//! admitted only once every item is local (`defra.view.sync.admission.complete`).
//! A peer that now serves another version of the group has that version
//! staged instead. The staged version is dropped once its definition is
//! neither served nor built here, once it is held already, or once no peer
//! serves it; while a peer is unreachable it is kept and asked again after a
//! backoff, across restarts (`defra.view.sync.admission.staged_reclaim`).
//!
//! Everything here runs at the network edge; each database read and
//! transaction crosses to a database worker.

use std::collections::BTreeSet;
use std::hash::BuildHasher;
use std::sync::{Arc, Weak};
use std::time::Duration;

use cid::Cid;
use db::ViewSwitchDriver;
use defra_core::view_block::GroupHeader;
use defra_pinc::prolly_pull::Pull;
use defra_pinc::{MessageSigner, PincTransport};
use p2p::message::{ViewGroupRequest, ViewPullRequest, ViewRef};
use p2p::transport::PeerId;
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, OnceCell};
use telemetry::StagedDrop;
use views::sync::{
    check_ancestor, Admitted, PushedBlocks, PushedVersion, ReceivedVersion, Staged, StagedMarker,
    Verdict,
};
use workers::Target;

use super::group::fetch_page;
use crate::view_pull::{admission_target, view_pull_protocol, ViewPullExchange};
use crate::{P2PError, P2PResult};

/// The first backoff after a fetch round no peer could answer.
const FIRST_BACKOFF: Duration = Duration::from_millis(250);

/// The longest backoff between fetch rounds.
const MAX_BACKOFF: Duration = Duration::from_secs(600);

/// How long fetching the headers one admission compares with takes at most;
/// past it the version is admitted without the rest (`OnMissing` =
/// "Compete").
const ANCESTRY_LIMIT: Duration = Duration::from_secs(20);

/// The most rounds of header fetches one admission takes.
const MAX_ANCESTRY_ROUNDS: usize = 64;

/// Where a taken push goes, set once the peer's transport exists: a push
/// taken before that is acknowledged and not admitted.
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
    fetches: HopscotchMap<Cid, String, RandomState>,
}

/// What one round of asking peers for a staged version's next page did.
enum Round {
    /// A page was recorded.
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

    /// Takes `version`, which `peer` pushed for the view `collection`
    /// (short ID `view`) and the gate took. `building` says its definition
    /// is the one a build or switch here fills.
    pub async fn take(
        self: &Arc<Self>,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: PushedVersion,
        building: bool,
    ) {
        match version {
            PushedVersion::Whole(version) => {
                if let Err(error) = self.admit_whole(peer, collection, view, version).await {
                    tracing::debug!(%peer, collection, %error, "a pushed view version was not admitted");
                }
            }
            PushedVersion::HeaderOnly { header_cid, header } => {
                if let Err(error) = self.stage(peer, collection, view, header_cid, header).await {
                    tracing::debug!(%peer, collection, %error, "a pushed view version was not staged");
                }
            }
        }
        if building {
            self.switches.switch_started(view);
        }
    }

    /// Admits a version pushed whole, with the headers its comparison needs
    /// fetched from `peer` first.
    async fn admit_whole(
        &self,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: ReceivedVersion,
    ) -> P2PResult<Admitted> {
        let ancestors = self.ancestors(peer, collection, view, &version).await;
        let db = self.db()?;
        let outcome = self
            .on_worker(admission_target(view), move || async move {
                db.admit_view_staged(view, version, ancestors).await
            })
            .await?;
        Ok(outcome)
    }

    /// Stages a version pushed with its header alone, and starts its fetch.
    async fn stage(
        self: &Arc<Self>,
        peer: &PeerId,
        collection: &str,
        view: u32,
        header_cid: Cid,
        header: GroupHeader,
    ) -> P2PResult<()> {
        let header_bytes = header
            .encode()
            .map_err(|error| P2PError::transport(error.to_string()))?;
        let marker = StagedMarker {
            collection: collection.to_owned(),
            peer: peer.to_string(),
            header: header_bytes,
        };
        let db = self.db()?;
        let staged = self
            .on_worker(admission_target(view), move || async move {
                db.stage_view_version(view, header_cid, header, marker)
                    .await
            })
            .await?;
        if staged {
            self.spawn_fetch(view, header_cid, collection.to_owned());
        }
        Ok(())
    }

    /// Starts the fetch of the staged version `header`, unless one runs.
    fn spawn_fetch(self: &Arc<Self>, view: u32, header: Cid, collection: String) {
        if self
            .fetches
            .insert_if_absent(header, collection.clone())
            .is_some()
        {
            return;
        }
        self.publish_staged(&collection);
        let intake = Arc::clone(self);
        self.edge
            .spawn_service(async move {
                intake.fetch(view, header).await;
                intake.fetches.remove(&header);
                intake.publish_staged(&collection);
            })
            .detach();
    }

    /// Reports the view `collection`'s staged versions: those whose fetch
    /// runs, as every staged version has one.
    fn publish_staged(&self, collection: &str) {
        let count = self
            .fetches
            .iter()
            .filter(|(_, staged)| staged == collection)
            .count();
        telemetry::set_view_staged(collection, count as u64);
    }

    /// Fetches the staged version `header` until it is admitted or dropped.
    async fn fetch(self: &Arc<Self>, view: u32, header: Cid) {
        let mut backoffs = 0u32;
        while self.db.strong_count() > 0 {
            match Box::pin(self.fetch_step(view, header)).await {
                Ok(Some(Round::Progress)) => backoffs = 0,
                Ok(None) => return,
                Ok(Some(Round::Unserved)) => {
                    if let Err(error) = self.drop_staged(view, header, StagedDrop::Abandoned).await
                    {
                        tracing::debug!(%header, %error, "a staged view version was not dropped");
                    } else {
                        return;
                    }
                    self.backoff(&mut backoffs).await;
                }
                Ok(Some(Round::Unreachable | Round::Refused)) => self.backoff(&mut backoffs).await,
                Err(error) => {
                    tracing::debug!(%header, %error, "a staged view version's fetch failed");
                    self.backoff(&mut backoffs).await;
                }
            }
        }
    }

    /// One step of a staged version's fetch: `None` once it is admitted or
    /// dropped, else what asking for its next page did.
    async fn fetch_step(self: &Arc<Self>, view: u32, header: Cid) -> P2PResult<Option<Round>> {
        let db = self.db()?;
        let Some(staged) = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_staged(view, header).await
            })
            .await?
        else {
            return Ok(None);
        };
        let db = self.db()?;
        let check = staged.clone();
        let held = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_staged_held(&check).await
            })
            .await?;
        match held {
            None => {
                self.drop_with(staged, false, StagedDrop::Definition)
                    .await?;
                return Ok(None);
            }
            Some(true) => {
                self.drop_with(staged, true, StagedDrop::Ancestor).await?;
                return Ok(None);
            }
            Some(false) => {}
        }
        let pusher = defra_pinc::parse_canonical_peer_id(&staged.marker.peer).ok();
        if let Some(version) = staged.whole() {
            let collection = staged.marker.collection.clone();
            let ancestors = match &pusher {
                Some(peer) => self.ancestors(peer, &collection, view, &version).await,
                None => Vec::new(),
            };
            let db = self.db()?;
            let outcome = self
                .on_worker(admission_target(view), move || async move {
                    db.admit_view_staged(view, version, ancestors).await
                })
                .await?;
            return Ok(match outcome {
                Admitted::New | Admitted::Superseded => None,
                Admitted::NoGeneration => Some(Round::Refused),
            });
        }
        Ok(Some(Box::pin(self.round(&staged, pusher)).await?))
    }

    /// Asks the pusher, then every other connected peer, for the staged
    /// version's next page, until one serves it.
    async fn round(self: &Arc<Self>, staged: &Staged, pusher: Option<PeerId>) -> P2PResult<Round> {
        let mut peers: Vec<PeerId> = pusher.iter().cloned().collect();
        let connected = p2p::P2PTransport::connected_peers(&self.transport)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        peers.extend(
            connected
                .into_iter()
                .filter(|peer| Some(peer) != pusher.as_ref()),
        );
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
                    self.take_served(&peer, &view, staged.view, page.header)
                        .await;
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
        view: u32,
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
        let Ok(header) = GroupHeader::decode(&bytes) else {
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
                    if let Err(error) = self.stage(peer, collection, view, header_cid, header).await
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

    /// Drops the staged version `header`, counting it under `case`.
    async fn drop_staged(&self, view: u32, header: Cid, case: StagedDrop) -> P2PResult<()> {
        let db = self.db()?;
        let staged = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_staged(view, header).await
            })
            .await?;
        match staged {
            Some(staged) => self.drop_with(staged, false, case).await,
            None => Ok(()),
        }
    }

    async fn drop_with(
        &self,
        staged: Staged,
        keep_header: bool,
        case: StagedDrop,
    ) -> P2PResult<()> {
        let db = self.db()?;
        let view = staged.view;
        tracing::debug!(header = %staged.header_cid, case = case.label(), "a staged view version is dropped");
        self.on_worker(admission_target(view), move || async move {
            db.drop_view_staged(staged, keep_header).await
        })
        .await?;
        telemetry::record_view_staged_dropped(case);
        Ok(())
    }

    /// The headers comparing `version` with its group's heads needs that
    /// this node lacks, fetched from `peer` round by round within
    /// [`ANCESTRY_LIMIT`]; whatever could not be fetched is left out.
    async fn ancestors(
        &self,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: &ReceivedVersion,
    ) -> Vec<(Cid, Vec<u8>)> {
        let mut fetched = Vec::new();
        let walk = self.walk_ancestors(peer, collection, view, version, &mut fetched);
        if let Err(error) = self
            .edge
            .timeout(ANCESTRY_LIMIT, walk)
            .await
            .unwrap_or_else(|_| Err(P2PError::transport("the ancestry fetch ran out of time")))
        {
            tracing::debug!(%peer, header = %version.header_cid, %error, "a view version's history was fetched in part");
        }
        fetched
    }

    async fn walk_ancestors(
        &self,
        peer: &PeerId,
        collection: &str,
        view: u32,
        version: &ReceivedVersion,
        fetched: &mut Vec<(Cid, Vec<u8>)>,
    ) -> P2PResult<()> {
        let versions = Arc::new(vec![version.clone()]);
        let definition = version.header.view;
        let shape = self.shape(collection).await?;
        let mut headers: Vec<(Cid, GroupHeader)> = Vec::new();
        let mut unavailable = BTreeSet::new();
        let mut pull: Option<Pull> = None;
        for _ in 0..MAX_ANCESTRY_ROUNDS {
            let db = self.db()?;
            let (asked, known) = (Arc::clone(&versions), Arc::new(headers.clone()));
            let missing: Vec<Cid> = self
                .on_worker(Target::LeastLoaded, move || async move {
                    db.view_missing_ancestors(view, definition.to_string(), asked, known)
                        .await
                })
                .await?
                .into_iter()
                .filter(|cid| !unavailable.contains(&cid.to_bytes()))
                .collect();
            if missing.is_empty() {
                break;
            }
            let got = match pull.as_mut() {
                Some(pull) => pull.fetch_blocks(missing.clone()).await?,
                None => {
                    let mut opened = self.open_pull(peer, collection, definition).await?;
                    let got = opened.fetch_blocks(missing.clone()).await?;
                    pull = Some(opened);
                    got
                }
            };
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
                    _ => {
                        unavailable.insert(cid.to_bytes());
                    }
                }
            }
        }
        if let Some(pull) = pull {
            pull.finish().await?;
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

    /// The group shape of the view `collection`'s active definition.
    async fn shape(&self, collection: &str) -> P2PResult<defra_core::view_block::GroupShape> {
        let db = self.db()?;
        let collection = collection.to_owned();
        let pulled = self
            .on_worker(Target::LeastLoaded, move || async move {
                db.view_to_pull(&collection).await
            })
            .await?;
        pulled
            .map(|view| view.shape)
            .ok_or_else(|| P2PError::transport("the view is not held here"))
    }

    /// Waits a jittered backoff, doubling from [`FIRST_BACKOFF`] up to
    /// [`MAX_BACKOFF`].
    async fn backoff(&self, backoffs: &mut u32) {
        let doubled = FIRST_BACKOFF.saturating_mul(1 << (*backoffs).min(16));
        let base = doubled.min(MAX_BACKOFF);
        *backoffs = backoffs.saturating_add(1);
        let jitter = RandomState::new().hash_one(*backoffs) % 1000;
        let delay = (base / 2 + base.mul_f64(jitter as f64 / 2000.0)).min(MAX_BACKOFF);
        self.edge.sleep(delay).await;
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
