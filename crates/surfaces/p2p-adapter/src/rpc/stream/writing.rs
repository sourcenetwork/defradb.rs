//! What a stream's serving side writes, each frame within [`WRITE_LIMIT`].

use defra_pinc::ProtocolSendStream;
use serde::Serialize;
use serde_bytes::ByteBuf;

use super::WRITE_LIMIT;
use crate::rpc::frame::{self, Failure, FrameError, Reply, CHUNK};

/// Why a stream ended before its last frame was sent.
#[derive(Debug, thiserror::Error)]
pub(super) enum Dropped {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the peer took nothing for {WRITE_LIMIT:?}")]
    TooSlow,
    #[error("the delivery ended without completing")]
    Cut,
}

/// A refusal at open: one error, and the stream is over.
pub(super) async fn refuse(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    failure: Failure,
) -> Result<(), Dropped> {
    write(edge, send, &Reply::Error(failure)).await?;
    finish(edge, send).await
}

/// One item as `Data`, or, past [`CHUNK`], as `Chunk`s and an `End`, which
/// together are one item.
pub(super) async fn write_item<T>(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    item: &T,
) -> Result<(), Dropped>
where
    T: Serialize,
{
    let body = serde_json::to_vec(item)
        .map_err(|error| FrameError::Codec(defra_core::Error::Serialization(error.to_string())))?;
    if body.len() <= CHUNK {
        return write(edge, send, &Reply::Data(ByteBuf::from(body))).await;
    }
    for chunk in body.chunks(CHUNK) {
        write(edge, send, &Reply::Chunk(ByteBuf::from(chunk))).await?;
    }
    write(edge, send, &Reply::End).await
}

/// A whole answer as a call with one answer gets it: `Ok`, or, past
/// [`CHUNK`], `Chunk`s and an `End`.
pub(super) async fn write_answer(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    body: Vec<u8>,
) -> Result<(), Dropped> {
    if body.len() <= CHUNK {
        return write(edge, send, &Reply::Ok(ByteBuf::from(body))).await;
    }
    for chunk in body.chunks(CHUNK) {
        write(edge, send, &Reply::Chunk(ByteBuf::from(chunk))).await?;
    }
    write(edge, send, &Reply::End).await
}

/// One frame, within [`WRITE_LIMIT`].
pub(super) async fn write(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    reply: &Reply,
) -> Result<(), Dropped> {
    match edge.timeout(WRITE_LIMIT, frame::write(send, reply)).await {
        Ok(written) => Ok(written?),
        Err(_) => Err(Dropped::TooSlow),
    }
}

pub(super) async fn finish(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
) -> Result<(), Dropped> {
    match edge.timeout(WRITE_LIMIT, send.finish()).await {
        Ok(finished) => Ok(finished.map_err(FrameError::from)?),
        Err(_) => Err(Dropped::TooSlow),
    }
}

/// Writes to `send` until its next write would wait for the peer, which reads
/// nothing: what is written after waits as long as a write may, which is
/// where a refusal to a peer that reads nothing waits.
#[cfg(test)]
pub(super) async fn stall(send: &mut ProtocolSendStream) {
    use futures::FutureExt;
    for _ in 0..1024 {
        match send.write_vec(vec![0; 1 << 16]).now_or_never() {
            Some(written) => written.expect("the peer is there"),
            None => return,
        }
    }
    panic!("a peer that reads nothing never held a write up");
}
