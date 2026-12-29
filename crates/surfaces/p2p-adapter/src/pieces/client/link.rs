//! Asking one peer for one part of a value.

use async_trait::async_trait;
use defra_pinc::ProtocolRecvStream;
use p2p::transport::PeerId;

use crate::pieces::message::{Error, PieceReply, PieceRequest, PROTOCOL};

const READ: usize = 64 * 1024;

/// How a node reaches the peers it asks.
#[async_trait]
pub(crate) trait PeerLink: Send + Sync + 'static {
    async fn connected(&self) -> Result<Vec<PeerId>, Error>;
    /// `peer`'s answer to `request`, refused when it is longer than `limit` bytes.
    async fn ask(
        &self,
        peer: &PeerId,
        request: &PieceRequest,
        limit: usize,
    ) -> Result<PieceReply, Error>;
}

pub(crate) struct PincLink(pub(crate) defra_pinc::PincTransport);

#[async_trait]
impl PeerLink for PincLink {
    async fn connected(&self) -> Result<Vec<PeerId>, Error> {
        p2p::P2PTransport::connected_peers(&self.0)
            .await
            .map_err(Error::Peers)
    }

    async fn ask(
        &self,
        peer: &PeerId,
        request: &PieceRequest,
        limit: usize,
    ) -> Result<PieceReply, Error> {
        loop {
            // The peer may be back after a kill, so the request moves to its newer
            // connection. The caller's patience ends the loop.
            match self.ask_once(peer, request, limit).await {
                Err(Error::Stream(defra_pinc::Error::NewerConnection)) => {}
                answer => return answer,
            }
        }
    }
}

impl PincLink {
    async fn ask_once(
        &self,
        peer: &PeerId,
        request: &PieceRequest,
        limit: usize,
    ) -> Result<PieceReply, Error> {
        let (_send, mut recv) = self
            .0
            .open_stream(peer, Vec::new(), &PROTOCOL, request.encode()?)
            .await
            .map_err(Error::Stream)?;
        read_reply(&mut recv, limit).await
    }
}

async fn read_reply(recv: &mut ProtocolRecvStream, limit: usize) -> Result<PieceReply, Error> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.map_err(Error::Stream)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > limit {
        return Err(Error::TooLong { len, limit });
    }
    let mut body = Vec::new();
    while body.len() < len {
        // Grows with what arrived, not with what the peer announced.
        let from = body.len();
        body.resize(len.min(from + READ), 0);
        recv.read_exact(&mut body[from..])
            .await
            .map_err(Error::Stream)?;
    }
    Ok(PieceReply::decode(&body)?)
}
