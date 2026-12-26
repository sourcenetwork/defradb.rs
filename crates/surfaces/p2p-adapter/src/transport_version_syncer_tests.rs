//! A version sync that its caller has left fetches no version it has not
//! begun. The target of the requests is a transport that only records them, so
//! the versions fetched are counted from what it was asked for.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use futures::FutureExt;
use kovan::Atom;
use p2p::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest,
    PushSEArtifactsRequest,
};
use p2p::transport::{MessageId, PeerAddr, PeerId};
use p2p::{
    DefraTopic, DynTransport, PushLogBroadcast, PushLogReply, PushLogRequest, QueryId,
    ReplicatorInfo,
};
use regolith::sync::Event;
use storage::{RegolithStore, RegolithStoreOptions};

use super::*;

const DEADLINE: Duration = Duration::from_secs(60);
const FIRST: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
const SECOND: &str = "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";

/// What the syncer asked its transport for, and the signals the test waits on.
struct Probe {
    asked: Atom<Vec<Cid>>,
    /// Set when the first block is asked for, which then waits for `release`.
    first_asked: Event,
    release: Event,
    /// Set once the transport is dropped: the last holder of it is the work
    /// the sync runs on a worker.
    worker_done: Event,
    /// The caller of a sync that leaves as soon as the first block is asked for.
    left: Option<Left>,
    /// Takes the request for a block, which then never arrives.
    accepts: bool,
}

struct Done(Arc<Probe>);

impl Drop for Done {
    fn drop(&mut self) {
        self.0.worker_done.set();
    }
}

#[derive(Clone)]
struct Recording {
    local: PeerId,
    probe: Arc<Probe>,
    _done: Arc<Done>,
}

impl Recording {
    fn new(left: Option<Left>) -> (Self, Arc<Probe>) {
        Self::taking(left, false)
    }

    /// A transport that takes the request for a block and never sends it.
    fn accepting() -> (Self, Arc<Probe>) {
        Self::taking(None, true)
    }

    fn taking(left: Option<Left>, accepts: bool) -> (Self, Arc<Probe>) {
        let probe = Arc::new(Probe {
            asked: Atom::new(Vec::new()),
            first_asked: Event::new(),
            release: Event::new(),
            worker_done: Event::new(),
            left,
            accepts,
        });
        let transport = Self {
            local: PeerId::new("recording".to_string()),
            probe: Arc::clone(&probe),
            _done: Arc::new(Done(Arc::clone(&probe))),
        };
        (transport, probe)
    }
}

impl Probe {
    fn asked(&self) -> Vec<String> {
        self.asked.load().iter().map(Cid::to_string).collect()
    }
}

/// A database on a worker pool, as a node's is, with the test binary's network
/// edge.
fn database() -> (Arc<db::DB>, edge::Edge) {
    let edge = edge::testing::edge();
    (database_on(edge.clone()), edge)
}

/// A database on a worker pool, as a node's is, with `edge` for its network.
fn database_on(edge: edge::Edge) -> Arc<db::DB> {
    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let store = RegolithStore::open_with_options(
        "version-sync",
        RegolithStoreOptions::memory().placed_on(&pool),
    )
    .unwrap();
    let db =
        Arc::new(db::DB::with_options(store, db::DbOptions::default().with_pool(pool)).unwrap());
    db.set_network(edge);
    db
}

fn syncer(db: &Arc<db::DB>, transport: Recording) -> DbTransportVersionSyncer {
    let blockstore = Arc::new(
        blockstore::DefraBlockstore::new(Arc::clone(db.store()), true).placed_on(db.pool()),
    );
    let merge_handler = Arc::new(db::merge::DbMergeHandler::new(
        Arc::clone(db),
        Arc::clone(&blockstore),
    ));
    DbTransportVersionSyncer::new(
        blockstore,
        merge_handler,
        Arc::clone(db),
        DynTransport::from_transport(transport),
    )
}

fn versions() -> Vec<String> {
    vec![FIRST.to_owned(), SECOND.to_owned()]
}

/// A sync whose caller is there fetches every version; one whose caller left
/// while the first was fetched, and whose first came to nothing, fetches no
/// other.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_sync_fetches_no_version_it_has_not_begun_once_its_caller_left() {
    let (db, edge) = database();
    for (stays, fetched) in [(true, versions()), (false, vec![FIRST.to_owned()])] {
        let left = Left::default();
        let (transport, probe) = Recording::new((!stays).then(|| left.clone()));
        probe.release.set();
        let syncer = syncer(&db, transport);
        let sync = syncer.sync(versions(), Vec::new(), left);
        edge.block_on(sync).unwrap().unwrap();
        assert_eq!(probe.asked(), fetched, "the caller stays: {stays}");
    }
}

/// The caller of a sync on a worker leaves by dropping the future that waits
/// for it: the worker goes on, finishes the version it began, and stops before
/// the next.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_sync_on_a_worker_stops_when_the_future_that_waits_for_it_is_dropped() {
    let (db, _edge) = database();
    let (transport, probe) = Recording::new(None);
    let syncer: Arc<dyn TransportVersionSyncer> = Arc::new(syncer(&db, transport));
    let mut call = syncer.sync_versions(versions(), Vec::new());
    assert!(
        (&mut call).now_or_never().is_none(),
        "the sync is still going"
    );
    workers::block_on_timeout(probe.first_asked.wait(), DEADLINE).unwrap();
    // Once the test lets go of it, the transport's last holder is the sync
    // the worker runs, so it is dropped when that sync ends.
    drop(call);
    drop(syncer);
    probe.release.set();
    workers::block_on_timeout(probe.worker_done.wait(), DEADLINE).unwrap();
    assert_eq!(probe.asked(), vec![FIRST.to_owned()]);
}

/// A sync whose request for a block was taken, and whose block never comes,
/// waits for it a while. It does not spin once the network stops, which ends a
/// sleep at once: it ends.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_sync_waiting_for_a_block_ends_when_the_network_stops() {
    let runtime = edge::EdgeRuntime::start(edge::EdgeConfig {
        threads: std::num::NonZeroUsize::new(1),
        thread_name: "version-sync-test".to_string(),
        ..edge::EdgeConfig::default()
    })
    .unwrap();
    let db = database_on(runtime.edge().clone());
    let (transport, probe) = Recording::accepting();
    let syncer: Arc<dyn TransportVersionSyncer> = Arc::new(syncer(&db, transport));
    let mut call = syncer.sync_versions(versions(), Vec::new());
    assert!((&mut call).now_or_never().is_none());
    workers::block_on_timeout(probe.first_asked.wait(), DEADLINE).unwrap();
    drop(call);
    drop(syncer);
    runtime.shutdown().unwrap();
    // The wait for the block lasts 30 seconds, and the worker does not end
    // until it does, unless the network's stopping ends it.
    workers::block_on_timeout(probe.worker_done.wait(), Duration::from_secs(10)).unwrap();
}

#[async_trait]
impl p2p::P2PTransport for Recording {
    type ResponseToken = ();

    fn local_peer_id(&self) -> &PeerId {
        &self.local
    }
    fn local_public_key_proto(&self) -> &[u8] {
        &[]
    }
    fn sign(&self, _data: &[u8]) -> p2p::Result<Vec<u8>> {
        Ok(Vec::new())
    }
    async fn dial(&self, _peer_id: &PeerId, _addrs: Vec<PeerAddr>) -> p2p::Result<()> {
        unreachable!()
    }
    async fn disconnect(&self, _peer_id: &PeerId) -> p2p::Result<()> {
        unreachable!()
    }
    async fn connected_peers(&self) -> p2p::Result<Vec<PeerId>> {
        unreachable!()
    }
    async fn listen_addresses(&self) -> p2p::Result<Vec<PeerAddr>> {
        unreachable!()
    }
    async fn poll_until_connected(&self, _p: &PeerId, _t: Duration) -> p2p::Result<()> {
        unreachable!()
    }
    async fn peer_addresses(&self) -> p2p::Result<Vec<String>> {
        unreachable!()
    }
    async fn subscribe(&self, _topic: DefraTopic) -> p2p::Result<bool> {
        unreachable!()
    }
    async fn unsubscribe(&self, _topic: DefraTopic) -> p2p::Result<bool> {
        unreachable!()
    }
    async fn publish(&self, _t: DefraTopic, _m: PushLogBroadcast) -> p2p::Result<MessageId> {
        unreachable!()
    }
    async fn topic_peers(&self, _topic: DefraTopic) -> p2p::Result<Vec<PeerId>> {
        unreachable!()
    }
    async fn send_pushlog_response(&self, _t: (), _r: PushLogReply) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_two_stream_request(
        &self,
        _p: &PeerId,
        _r: PushLogRequest,
    ) -> p2p::Result<PushLogReply> {
        unreachable!()
    }
    async fn send_doc_sync_request(&self, _p: &PeerId, _r: DocSyncRequest) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_branchable_sync_request(
        &self,
        _p: &PeerId,
        _r: BranchableSyncRequest,
    ) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_car_response_token(&self, _t: (), _d: Vec<u8>) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_doc_sync_response_token(&self, _t: (), _r: DocSyncReply) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_branchable_sync_response_token(
        &self,
        _t: (),
        _r: BranchableSyncReply,
    ) -> p2p::Result<()> {
        unreachable!()
    }
    async fn send_se_artifacts(&self, _p: &PeerId, _r: PushSEArtifactsRequest) -> p2p::Result<()> {
        unreachable!()
    }
    /// Records the block asked for, and refuses it: no peer has it. The first
    /// is where the caller leaves, and waits for the test to let it go on.
    async fn sync_blocks(&self, root: Cid, _p: Vec<PeerId>, _m: Vec<Cid>) -> p2p::Result<QueryId> {
        let mut first = false;
        self.probe.asked.rcu(|asked| {
            first = asked.is_empty();
            let mut next = asked.clone();
            next.push(root);
            next
        });
        if self.probe.accepts {
            self.probe.first_asked.set();
            return Ok(QueryId(1));
        }
        if first {
            if let Some(left) = &self.probe.left {
                left.0.store(true, std::sync::atomic::Ordering::Release);
            }
            self.probe.first_asked.set();
            self.probe.release.wait().await;
        }
        Err(p2p::Error::Transport("no peer has the block".into()))
    }
    async fn cancel_sync(&self, _q: QueryId) -> p2p::Result<bool> {
        unreachable!()
    }
    async fn create_replicator(&self, _p: &PeerId, _c: Vec<String>) -> p2p::Result<()> {
        unreachable!()
    }
    async fn delete_replicator(&self, _p: &PeerId) -> p2p::Result<()> {
        unreachable!()
    }
    async fn list_replicators(&self) -> p2p::Result<Vec<ReplicatorInfo>> {
        unreachable!()
    }
    async fn get_replicator(&self, _p: &PeerId) -> p2p::Result<Option<ReplicatorInfo>> {
        unreachable!()
    }
    async fn remove_replicator_collections(
        &self,
        _p: &PeerId,
        _c: Vec<String>,
    ) -> p2p::Result<bool> {
        unreachable!()
    }
    async fn shutdown(&self) -> p2p::Result<()> {
        unreachable!()
    }
}
