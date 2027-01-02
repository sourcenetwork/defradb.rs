//! Serves piece requests on the node's registered stream protocol.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::{InboundStream, StreamHandler, StreamProtocol};
use p2p::rt::time::timeout;

use super::message::{Error, PieceRequest, PATIENCE, PROTOCOL, STEP};
use super::PieceServer;

pub(crate) struct PieceHandler {
    server: PieceServer,
}

impl PieceHandler {
    pub(crate) fn new(server: PieceServer) -> Self {
        Self { server }
    }

    async fn reply(&self, stream: &mut InboundStream) -> Result<(), Error> {
        let bytes = stream.request.release();
        let Ok(request) = PieceRequest::decode(&bytes) else {
            return Ok(());
        };
        let reply = match timeout(PATIENCE, self.server.answer(&stream.peer, request)).await {
            Ok(reply) => reply,
            Err(_) => return Err(Error::Silent),
        };
        let Ok(body) = reply.encode() else {
            return Ok(());
        };
        send_reply(&mut stream.send, &body, PATIENCE).await
    }
}

pub(crate) fn registration(server: PieceServer) -> (StreamProtocol, Arc<dyn StreamHandler>) {
    let handler: Arc<dyn StreamHandler> = Arc::new(PieceHandler::new(server));
    (PROTOCOL, handler)
}

#[async_trait]
impl StreamHandler for PieceHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        if let Err(error) = self.reply(stream).await {
            tracing::debug!(%error, "pieces reply not sent");
        }
    }
}

/// Where a reply's bytes go.
#[async_trait]
trait ReplySink: Send {
    async fn take(&mut self, bytes: &[u8]) -> Result<(), defra_pinc::Error>;
    async fn finish(&mut self) -> Result<(), defra_pinc::Error>;
}

#[async_trait]
impl ReplySink for defra_pinc::ProtocolSendStream {
    async fn take(&mut self, bytes: &[u8]) -> Result<(), defra_pinc::Error> {
        self.write_all(bytes).await
    }

    async fn finish(&mut self) -> Result<(), defra_pinc::Error> {
        defra_pinc::ProtocolSendStream::finish(self).await
    }
}

/// One step of a reply must be taken within `patience`.
async fn taken<F, T>(patience: Duration, step: F) -> Result<T, Error>
where
    F: Future<Output = defra_pinc::Result<T>>,
{
    match timeout(patience, step).await {
        Ok(answer) => answer.map_err(Error::Stream),
        Err(_) => Err(Error::Silent),
    }
}

/// A reader that stops taking bytes must lose its stream before the protocol's deadline.
async fn send_reply<S>(sink: &mut S, body: &[u8], patience: Duration) -> Result<(), Error>
where
    S: ReplySink,
{
    let len = (body.len() as u32).to_be_bytes();
    taken(patience, sink.take(&len)).await?;
    for step in body.chunks(STEP) {
        taken(patience, sink.take(step)).await?;
    }
    // Everything queued still drains under the protocol's deadline.
    sink.finish().await.map_err(Error::Stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p2p::rt::time::sleep;

    /// Takes each step after `pause`, and stops taking after `steps`.
    struct SlowSink {
        pause: Duration,
        steps: usize,
        taken: Vec<u8>,
        finished: bool,
    }

    impl SlowSink {
        fn new(pause: Duration, steps: usize) -> Self {
            Self {
                pause,
                steps,
                taken: Vec::new(),
                finished: false,
            }
        }
    }

    #[async_trait]
    impl ReplySink for SlowSink {
        async fn take(&mut self, bytes: &[u8]) -> Result<(), defra_pinc::Error> {
            if self.steps == 0 {
                std::future::pending::<()>().await;
            }
            self.steps -= 1;
            sleep(self.pause).await;
            self.taken.extend_from_slice(bytes);
            Ok(())
        }

        async fn finish(&mut self) -> Result<(), defra_pinc::Error> {
            self.finished = true;
            Ok(())
        }
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.piece.fetch.retry")]
    async fn a_slow_reader_that_keeps_reading_gets_the_whole_reply() {
        let body = vec![7u8; 10 * STEP];
        let patience = Duration::from_millis(600);
        let mut sink = SlowSink::new(Duration::from_millis(100), usize::MAX);
        send_reply(&mut sink, &body, patience).await.unwrap();
        let mut expected = (body.len() as u32).to_be_bytes().to_vec();
        expected.extend_from_slice(&body);
        assert_eq!(sink.taken, expected);
        assert!(sink.finished);
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.piece.fetch.retry")]
    async fn a_reader_that_stops_reading_loses_its_stream() {
        let body = vec![7u8; 10 * STEP];
        let patience = Duration::from_millis(300);
        let mut sink = SlowSink::new(Duration::from_millis(10), 3);
        let error = send_reply(&mut sink, &body, patience).await.unwrap_err();
        assert!(matches!(error, Error::Silent), "{error}");
        assert!(!sink.finished);
    }
}
