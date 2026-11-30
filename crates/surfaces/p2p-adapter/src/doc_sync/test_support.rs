use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::P2PResult;
use async_trait::async_trait;
use cid::Cid;
use p2p::message::DocSyncRequest;

use p2p::transport::PeerId;

use crate::transport_doc_pusher::TransportDocPusher;

use super::dispatch::DocSyncDispatch;
use crate::{P2PError, P2PErrorExt as _};

/// Satisfies `TransportDocPusher` for doc-sync tests. `sync_documents` calls
/// only `validate_collection_exists`; every
/// other method is unreachable from these tests and panics if that
/// assumption ever breaks.
pub(crate) struct StubPusher;

impl StubPusher {
    pub(crate) fn arc() -> Arc<dyn TransportDocPusher> {
        Arc::new(Self)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl TransportDocPusher for StubPusher {
    async fn push_existing_docs(
        &self,
        _peer_id: &PeerId,
        _collections: &[String],
        _replicator: &p2p::ReplicatorInfo,
        _se_key: Option<&[u8]>,
        _se_identity_pubkey: Option<&[u8]>,
        _install_incarnation: u64,
    ) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn retry_doc(
        &self,
        _peer_id: &PeerId,
        _doc_id: &str,
        _collection_id: &str,
        _generation: u64,
    ) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn retry_collection_commit(
        &self,
        _peer_id: &PeerId,
        _collection_id: &str,
        _generation: u64,
    ) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn load_document_head_blocks(
        &self,
        _doc_id: &str,
    ) -> P2PResult<Vec<(Cid, bytes::Bytes)>> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn load_doc_creator_did(
        &self,
        _collection_name: &str,
        _doc_id: &str,
    ) -> P2PResult<Option<String>> {
        unimplemented!("not reached by doc-sync tests")
    }

    fn get_collection_id(&self, _name: &str) -> Option<String> {
        unimplemented!("not reached by doc-sync tests")
    }

    fn get_collection_name(&self, _collection_id: &str) -> P2PResult<Option<String>> {
        unimplemented!("not reached by doc-sync tests")
    }

    fn list_collections(&self) -> P2PResult<Vec<String>> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn remove_persisted_collections(
        &self,
        _peer_id: &str,
        _removed: &[String],
    ) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn delete_persisted_replicator(&self, _peer_id: &str) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn persist_p2p_documents(&self, _doc_ids: &[String]) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn load_p2p_documents(&self) -> P2PResult<Vec<String>> {
        unimplemented!("not reached by doc-sync tests")
    }

    async fn persist_p2p_collections(&self, _collections: &[String]) -> P2PResult<()> {
        unimplemented!("not reached by doc-sync tests")
    }

    fn validate_collection_exists(&self, _name: &str) -> P2PResult<()> {
        Ok(())
    }

    fn validate_branchable_collection(&self, _collection_id: &str) -> P2PResult<()> {
        Ok(())
    }
}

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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocSyncDispatch for FailingDispatch {
    type Peer = String;

    const SEND_CONFIRMS_REPLY: bool = false;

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
/// reachable without a live transport. `CONFIRMS` selects the transport's
/// reply semantics, so one double covers iroh and libp2p.
pub(crate) struct MixedDispatch<const CONFIRMS: bool> {
    peer_count: usize,
    failing_peers: usize,
}

impl<const CONFIRMS: bool> MixedDispatch<CONFIRMS> {
    pub(crate) fn new(peer_count: usize, failing_peers: usize) -> Self {
        Self {
            peer_count,
            failing_peers,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<const CONFIRMS: bool> DocSyncDispatch for MixedDispatch<CONFIRMS> {
    type Peer = String;

    const SEND_CONFIRMS_REPLY: bool = CONFIRMS;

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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocSyncDispatch for SlowDispatch {
    type Peer = String;

    const SEND_CONFIRMS_REPLY: bool = true;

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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocSyncDispatch for ReportingDispatch {
    type Peer = String;

    const SEND_CONFIRMS_REPLY: bool = false;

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
