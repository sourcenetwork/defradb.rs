//! The client-sign session's frames on a WebSocket: each frame is one JSON
//! text message, fragmented into bounded RFC 6455 frames when it is large.

use std::collections::VecDeque;
use std::fmt::Display;
use std::io::{self, Write};
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use async_tungstenite::tungstenite::{
    protocol::frame::{
        coding::{Data, OpCode},
        Frame,
    },
    Message,
};
use db::stream::signing::{json, ClientFrame, Inbound, ServerFrame};
use db::stream::FrameError;
use futures::{Sink, Stream, StreamExt};
use serde_json::Value;

pub(crate) const MAX_FRAME: usize = 1024 * 1024;
/// Bounds each encoded logical message, including hex-encoded signing blocks.
/// JSON and hex conversion run on the socket task; this limit does not create
/// a separate executor for that work.
pub(crate) const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const CHUNK_SIZE: usize = 256 * 1024;

#[derive(Default)]
struct BoundedBuffer {
    bytes: Vec<u8>,
    exceeded: bool,
}

impl Write for BoundedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_MESSAGE - self.bytes.len() {
            self.exceeded = true;
            return Err(io::Error::other("signing message too large"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `value` as the WebSocket messages that carry it: one text message, or
/// text and continuation frames of at most `CHUNK_SIZE` bytes each.
fn encode(value: &Value) -> Result<Vec<Message>, FrameError> {
    let mut buffer = BoundedBuffer::default();
    if let Err(error) = serde_json::to_writer(&mut buffer, value) {
        return Err(if buffer.exceeded {
            FrameError::TooLarge
        } else {
            FrameError::Protocol(error.to_string())
        });
    }
    let data = buffer.bytes;
    if data.len() <= CHUNK_SIZE {
        let text =
            String::from_utf8(data).map_err(|error| FrameError::Protocol(error.to_string()))?;
        return Ok(vec![Message::Text(text.into())]);
    }
    let chunks = data.chunks(CHUNK_SIZE);
    let count = chunks.len();
    Ok(chunks
        .enumerate()
        .map(|(index, chunk)| {
            let opcode = if index == 0 {
                Data::Text
            } else {
                Data::Continue
            };
            let frame = Frame::message(chunk.to_vec(), OpCode::Data(opcode), index + 1 == count);
            Message::Frame(frame)
        })
        .collect())
}

/// A WebSocket that sends JSON values. A value too large for one message is
/// refused before any of its frames is sent.
pub(crate) struct JsonSocket<S> {
    socket: S,
    queue: VecDeque<Message>,
}

impl<S> JsonSocket<S> {
    pub(crate) fn new(socket: S) -> Self {
        Self {
            socket,
            queue: VecDeque::new(),
        }
    }

    fn poll_drain<E>(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>>
    where
        S: Sink<Message, Error = E> + Unpin,
        E: Display,
    {
        while !self.queue.is_empty() {
            ready!(Pin::new(&mut self.socket).poll_ready(cx)).map_err(connection)?;
            if let Some(message) = self.queue.pop_front() {
                Pin::new(&mut self.socket)
                    .start_send(message)
                    .map_err(connection)?;
            }
        }
        Poll::Ready(Ok(()))
    }
}

fn connection<E>(error: E) -> FrameError
where
    E: Display,
{
    FrameError::Connection(error.to_string())
}

impl<S, E> Sink<Value> for JsonSocket<S>
where
    S: Sink<Message, Error = E> + Unpin,
    E: Display,
{
    type Error = FrameError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        self.get_mut().poll_drain(cx)
    }

    fn start_send(self: Pin<&mut Self>, value: Value) -> Result<(), FrameError> {
        let messages = encode(&value)?;
        self.get_mut().queue.extend(messages);
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.socket)
            .poll_flush(cx)
            .map_err(connection)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.socket)
            .poll_close(cx)
            .map_err(connection)
    }
}

/// The server's end of a session on a WebSocket. The first message is read
/// as the session's start and every later one as an answer; the stream ends
/// when the socket closes or fails.
pub(crate) struct ServerSocket<S> {
    json: JsonSocket<S>,
    started: bool,
}

impl<S> ServerSocket<S> {
    pub(crate) fn new(socket: S) -> Self {
        Self {
            json: JsonSocket::new(socket),
            started: false,
        }
    }

    /// Open the next session on the same socket: its next text message is a
    /// start again, not an answer to the one that just finished.
    pub(crate) fn restart(&mut self) {
        self.started = false;
    }
}

impl<S, E> Sink<ServerFrame> for ServerSocket<S>
where
    S: Sink<Message, Error = E> + Unpin,
    E: Display,
{
    type Error = FrameError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_ready(cx)
    }

    fn start_send(self: Pin<&mut Self>, frame: ServerFrame) -> Result<(), FrameError> {
        Pin::new(&mut self.get_mut().json).start_send(json::encode_server(&frame))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_close(cx)
    }
}

impl<S, E> Stream for ServerSocket<S>
where
    S: Stream<Item = Result<Message, E>> + Unpin,
{
    type Item = Inbound;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Inbound>> {
        let this = self.get_mut();
        let Some(Ok(message)) = ready!(this.json.socket.poll_next_unpin(cx)) else {
            return Poll::Ready(None);
        };
        Poll::Ready(match message {
            // A keep-alive is not the session's start: it leaves the start
            // slot for the first application message that arrives.
            Message::Text(text) if !this.started => {
                this.started = true;
                Some(json::decode_start(&text))
            }
            Message::Text(text) => Some(json::decode_answer(&text)),
            Message::Binary(_) => Some(json::unreadable()),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Some(Inbound::KeepAlive),
            Message::Close(_) => None,
        })
    }
}

/// The client's end of a session on a WebSocket.
pub(crate) struct ClientSocket<S> {
    json: JsonSocket<S>,
}

impl<S> ClientSocket<S> {
    pub(crate) fn new(socket: S) -> Self {
        Self {
            json: JsonSocket::new(socket),
        }
    }
}

impl<S, E> Sink<ClientFrame> for ClientSocket<S>
where
    S: Sink<Message, Error = E> + Unpin,
    E: Display,
{
    type Error = FrameError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_ready(cx)
    }

    fn start_send(self: Pin<&mut Self>, frame: ClientFrame) -> Result<(), FrameError> {
        Pin::new(&mut self.get_mut().json).start_send(json::encode_client(&frame))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), FrameError>> {
        Pin::new(&mut self.get_mut().json).poll_close(cx)
    }
}

impl<S, E> Stream for ClientSocket<S>
where
    S: Stream<Item = Result<Message, E>> + Unpin,
    E: Display,
{
    type Item = Result<ServerFrame, FrameError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(message) = ready!(self.get_mut().json.socket.poll_next_unpin(cx)) else {
            return Poll::Ready(None);
        };
        Poll::Ready(Some(message.map_err(connection).and_then(|message| {
            let Message::Text(text) = message else {
                return Err(FrameError::Protocol("expected a text message".into()));
            };
            if text.len() > MAX_MESSAGE {
                return Err(FrameError::TooLarge);
            }
            let value = serde_json::from_str(&text)
                .map_err(|error| FrameError::Protocol(error.to_string()))?;
            json::decode_server(value).map_err(|error| match error {
                db::Error::StreamFrame(error) => error,
                other => FrameError::Protocol(other.to_string()),
            })
        })))
    }
}

#[cfg(test)]
#[path = "../tests/unit/client_signing_wire.rs"]
mod tests;
