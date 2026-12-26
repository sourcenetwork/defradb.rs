//! Serves piece requests on the node's registered stream protocol.

use std::sync::Arc;

use async_trait::async_trait;
use defra_pinc::{InboundStream, StreamHandler, StreamProtocol};

use super::message::{PieceRequest, PROTOCOL};
use super::PieceServer;

pub(crate) struct PieceHandler {
    server: PieceServer,
}

impl PieceHandler {
    pub(crate) fn new(server: PieceServer) -> Self {
        Self { server }
    }
}

pub(crate) fn registration(server: PieceServer) -> (StreamProtocol, Arc<dyn StreamHandler>) {
    let handler: Arc<dyn StreamHandler> = Arc::new(PieceHandler::new(server));
    (PROTOCOL, handler)
}

#[async_trait]
impl StreamHandler for PieceHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        let bytes = stream.request.release();
        let Ok(request) = PieceRequest::decode(&bytes) else {
            return;
        };
        let reply = self.server.answer(&stream.peer, request).await;
        let Ok(body) = reply.encode() else {
            return;
        };
        let len = (body.len() as u32).to_be_bytes();
        if stream.send.write_all(&len).await.is_err() {
            return;
        }
        if stream.send.write_vec(body).await.is_err() {
            return;
        }
        let _ = stream.send.finish().await;
    }
}
