//! Asking one peer for one part of a value.

use std::future::Future;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::ProtocolRecvStream;
use p2p::rt::time::timeout;
use p2p::transport::PeerId;

use crate::pieces::message::{Error, PieceReply, PieceRequest, LONGEST_REPLY, PROTOCOL, STEP};

/// How a node reaches the peers it asks.
#[async_trait]
pub(crate) trait PeerLink: Send + Sync + 'static {
    async fn connected(&self) -> Result<Vec<PeerId>, Error>;
    /// `peer`'s answer to `request`, refused when it is longer than `limit` bytes and
    /// given up when the peer is silent for `patience` or far too slow.
    async fn ask(
        &self,
        peer: &PeerId,
        request: &PieceRequest,
        limit: usize,
        patience: Duration,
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
        patience: Duration,
    ) -> Result<PieceReply, Error> {
        let opened = self
            .0
            .open_stream(peer, Vec::new(), &PROTOCOL, request.encode()?);
        let (_send, mut recv) = heard(patience, opened).await?;
        read_reply(&mut recv, limit, patience).await
    }
}

/// Where a reply's bytes come from.
#[async_trait]
trait ReplyBytes: Send {
    async fn fill(&mut self, buf: &mut [u8]) -> Result<(), defra_pinc::Error>;
}

#[async_trait]
impl ReplyBytes for ProtocolRecvStream {
    async fn fill(&mut self, buf: &mut [u8]) -> Result<(), defra_pinc::Error> {
        self.read_exact(buf).await
    }
}

/// One step of a reply. The time limit is per step, so a long reply over a slow link
/// still arrives.
async fn heard<T, F>(patience: Duration, step: F) -> Result<T, Error>
where
    F: Future<Output = Result<T, defra_pinc::Error>>,
{
    match timeout(patience, step).await {
        Ok(answer) => answer.map_err(Error::Stream),
        Err(_) => Err(Error::Silent),
    }
}

async fn read_reply<S>(recv: &mut S, limit: usize, patience: Duration) -> Result<PieceReply, Error>
where
    S: ReplyBytes,
{
    let whole = patience.saturating_mul(LONGEST_REPLY);
    timeout(whole, read_steps(recv, limit, patience))
        .await
        .unwrap_or(Err(Error::TooSlow))
}

async fn read_steps<S>(recv: &mut S, limit: usize, patience: Duration) -> Result<PieceReply, Error>
where
    S: ReplyBytes,
{
    let mut len = [0u8; 4];
    heard(patience, recv.fill(&mut len)).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > limit {
        return Err(Error::TooLong { len, limit });
    }
    let mut body = Vec::new();
    while body.len() < len {
        // Grows with what arrived, not with what the peer announced.
        let from = body.len();
        body.resize(len.min(from + STEP), 0);
        heard(patience, recv.fill(&mut body[from..])).await?;
    }
    Ok(PieceReply::decode(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends `bytes` with a pause before each step, and then nothing.
    struct Slow {
        bytes: std::collections::VecDeque<u8>,
        pause: Duration,
    }

    #[async_trait]
    impl ReplyBytes for Slow {
        async fn fill(&mut self, buf: &mut [u8]) -> Result<(), defra_pinc::Error> {
            p2p::rt::time::sleep(self.pause).await;
            if self.bytes.len() < buf.len() {
                std::future::pending::<()>().await;
            }
            let len = buf.len();
            for (slot, byte) in buf.iter_mut().zip(self.bytes.drain(..len)) {
                *slot = byte;
            }
            Ok(())
        }
    }

    const BUSY: Duration = Duration::from_millis(30);

    /// Takes [`BUSY`] for each step. It blocks instead of waiting, so a step is
    /// never late for its own limit, however slow the machine is.
    struct Busy(std::collections::VecDeque<u8>);

    #[async_trait]
    impl ReplyBytes for Busy {
        async fn fill(&mut self, buf: &mut [u8]) -> Result<(), defra_pinc::Error> {
            p2p::rt::yield_now().await;
            std::thread::sleep(BUSY);
            let len = buf.len();
            for (slot, byte) in buf.iter_mut().zip(self.0.drain(..len)) {
                *slot = byte;
            }
            Ok(())
        }
    }

    /// A ten step reply, and a peer that sends one `share`th of it.
    fn slow(share: usize) -> (PieceReply, Slow) {
        let reply = PieceReply::Bytes(vec![7; 10 * STEP]);
        let body = reply.encode().unwrap();
        let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(&body[..body.len() / share]);
        let slow = Slow {
            bytes: bytes.into(),
            pause: Duration::from_millis(100),
        };
        (reply, slow)
    }

    const PATIENCE: Duration = Duration::from_millis(600);

    #[nuclei::test]
    #[mantra_macros::req_test("defra.piece.fetch.retry")]
    async fn a_reply_that_takes_longer_than_the_patience_still_arrives() {
        let (reply, mut slow) = slow(1);
        let read = read_reply(&mut slow, 20 * STEP, PATIENCE).await.unwrap();
        assert_eq!(read, reply);
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.piece.fetch.retry")]
    async fn a_peer_that_sends_just_fast_enough_is_given_up_in_the_end() {
        // Every step is in time, and together they take twice the longest reply's.
        let body = PieceReply::Bytes(vec![7; 110 * STEP]).encode().unwrap();
        let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(&body);
        let mut busy = Busy(bytes.into());
        let error = read_reply(&mut busy, 120 * STEP, BUSY * 4 / 3)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::TooSlow), "{error}");
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.piece.fetch.retry")]
    async fn a_peer_that_stops_half_way_is_given_up() {
        let (_, mut slow) = slow(2);
        let error = read_reply(&mut slow, 20 * STEP, PATIENCE)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Silent), "{error}");
    }
}
