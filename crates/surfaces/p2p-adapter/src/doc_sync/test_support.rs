use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cid::Cid;
use regolith::sync::Atom;

use crate::P2PResult;
use async_trait::async_trait;
use p2p::message::DocSyncRequest;

use super::dispatch::DocSyncDispatch;
use crate::P2PError;

/// Reports `peer_count` connected peers and fails every send, so
/// `sync_documents`'s `!any_sent` branch is reachable without a live
/// transport or a real timeout.
pub(crate) struct FailingDispatch {
    peer_count: usize,
    pub(crate) send_attempts: AtomicUsize,
}

impl FailingDispatch {
    pub(crate) fn with_peers(peer_count: usize) -> Self {
        Self {
            peer_count,
            send_attempts: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl DocSyncDispatch for FailingDispatch {
    type Peer = String;

    async fn connected_peers(&self) -> P2PResult<Vec<Self::Peer>> {
        Ok((0..self.peer_count).map(|i| format!("peer-{i}")).collect())
    }

    fn sign_request(&self, _request: &mut DocSyncRequest) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_request(
        &self,
        _peer: &Self::Peer,
        _request: DocSyncRequest,
    ) -> P2PResult<()> {
        self.send_attempts.fetch_add(1, Ordering::SeqCst);
        Err(P2PError::transport("send failed"))
    }
}

/// Reports `peer_count` connected peers and sends successfully to all but the
/// last `failing_peers` of them, so "one peer answered, one stayed silent" is
/// reachable without a live transport.
pub(crate) struct MixedDispatch {
    peer_count: usize,
    failing_peers: usize,
}

impl MixedDispatch {
    pub(crate) fn new(peer_count: usize, failing_peers: usize) -> Self {
        Self {
            peer_count,
            failing_peers,
        }
    }
}

#[async_trait]
impl DocSyncDispatch for MixedDispatch {
    type Peer = String;

    async fn connected_peers(&self) -> P2PResult<Vec<Self::Peer>> {
        Ok((0..self.peer_count).map(|i| format!("peer-{i}")).collect())
    }

    fn sign_request(&self, _request: &mut DocSyncRequest) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_request(
        &self,
        peer: &Self::Peer,
        _request: DocSyncRequest,
    ) -> P2PResult<()> {
        let index: usize = peer
            .trim_start_matches("peer-")
            .parse()
            .expect("test peers are named peer-N");
        if index >= self.peer_count - self.failing_peers {
            return Err(P2PError::transport("peer stayed silent"));
        }
        Ok(())
    }
}

/// Reports `peer_count` connected peers and takes `delay` to send to each, so
/// a dispatch that ignores the caller's remaining budget shows up as wall
/// clock rather than as a wrong return value.
pub(crate) struct SlowDispatch {
    peer_count: usize,
    delay: Duration,
}

impl SlowDispatch {
    pub(crate) fn new(peer_count: usize, delay: Duration) -> Self {
        Self { peer_count, delay }
    }
}

#[async_trait]
impl DocSyncDispatch for SlowDispatch {
    type Peer = String;

    async fn connected_peers(&self) -> P2PResult<Vec<Self::Peer>> {
        Ok((0..self.peer_count).map(|i| format!("peer-{i}")).collect())
    }

    fn sign_request(&self, _request: &mut DocSyncRequest) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_request(
        &self,
        _peer: &Self::Peer,
        _request: DocSyncRequest,
    ) -> P2PResult<()> {
        p2p::rt::time::sleep(self.delay).await;
        Ok(())
    }
}

/// One connected peer whose send publishes a merge report for each of
/// `reports` on `bus` before it returns, as a reply's merges would. The
/// reports are published after `sync_documents` subscribed, because it
/// subscribes before it sends.
pub(crate) struct ReportingDispatch {
    bus: Arc<events::ChannelBus>,
    reports: Vec<String>,
}

impl ReportingDispatch {
    pub(crate) fn new(bus: Arc<events::ChannelBus>, reports: &[&str]) -> Self {
        Self {
            bus,
            reports: reports.iter().map(|doc_id| doc_id.to_string()).collect(),
        }
    }
}

/// A merge report naming `doc_id`.
pub(crate) fn merge_report(doc_id: &str) -> events::Message {
    events::Message::merge_complete(events::MergeCompleteData {
        doc_id: doc_id.to_string(),
        subject_doc_id: None,
        cid: Cid::default(),
        collection_id: "collection".to_string(),
        by_peer: String::new(),
    })
}

#[async_trait]
impl DocSyncDispatch for ReportingDispatch {
    type Peer = String;

    async fn connected_peers(&self) -> P2PResult<Vec<Self::Peer>> {
        Ok(vec!["peer-0".to_string()])
    }

    fn sign_request(&self, _request: &mut DocSyncRequest) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_request(
        &self,
        _peer: &Self::Peer,
        _request: DocSyncRequest,
    ) -> P2PResult<()> {
        use events::Bus as _;
        for doc_id in &self.reports {
            self.bus.publish(merge_report(doc_id));
        }
        Ok(())
    }
}

/// One connected peer that records the document IDs of every request it is
/// sent and reports a merge for each document it holds, so a retry's requests
/// can be read back without a live transport.
pub(crate) struct RecordingDispatch {
    bus: Arc<events::ChannelBus>,
    holds: Vec<String>,
    asked: Atom<Vec<Vec<String>>>,
}

impl RecordingDispatch {
    pub(crate) fn new(bus: Arc<events::ChannelBus>, holds: &[&str]) -> Self {
        Self {
            bus,
            holds: holds.iter().map(|doc_id| doc_id.to_string()).collect(),
            asked: Atom::new(Vec::new()),
        }
    }

    pub(crate) fn asked(&self) -> Vec<Vec<String>> {
        self.asked.load_clone()
    }
}

#[async_trait]
impl DocSyncDispatch for RecordingDispatch {
    type Peer = String;

    async fn connected_peers(&self) -> P2PResult<Vec<Self::Peer>> {
        Ok(vec!["peer-0".to_string()])
    }

    fn sign_request(&self, _request: &mut DocSyncRequest) -> P2PResult<()> {
        Ok(())
    }

    async fn send_doc_sync_request(
        &self,
        _peer: &Self::Peer,
        request: DocSyncRequest,
    ) -> P2PResult<()> {
        use events::Bus as _;
        let doc_ids = request.doc_ids.clone();
        self.asked.rcu(|asked| {
            let mut asked = asked.clone();
            asked.push(doc_ids.clone());
            asked
        });
        for doc_id in &request.doc_ids {
            if self.holds.contains(doc_id) {
                self.bus.publish(merge_report(doc_id));
            }
        }
        Ok(())
    }
}
