use std::pin::Pin;
use std::task::{Context, Poll};

use futures::{Sink, Stream, StreamExt};

/// A sending half and a receiving half as one duplex transport, the shape
/// every core stream runs over. A socket that comes as two halves (a P2P
/// stream's send and receive sides, an in-memory channel pair) becomes one
/// transport through it.
pub struct Duplex<Tx, Rx> {
    tx: Tx,
    rx: Rx,
}

impl<Tx, Rx> Duplex<Tx, Rx> {
    /// One transport sending through `tx` and receiving from `rx`.
    pub fn new(tx: Tx, rx: Rx) -> Self {
        Self { tx, rx }
    }
}

impl<Tx, Rx, Item> Sink<Item> for Duplex<Tx, Rx>
where
    Tx: Sink<Item> + Unpin,
    Rx: Unpin,
{
    type Error = Tx::Error;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.get_mut().tx).poll_ready(cx)
    }

    fn start_send(self: Pin<&mut Self>, item: Item) -> Result<(), Self::Error> {
        Pin::new(&mut self.get_mut().tx).start_send(item)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.get_mut().tx).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.get_mut().tx).poll_close(cx)
    }
}

impl<Tx, Rx> Stream for Duplex<Tx, Rx>
where
    Tx: Unpin,
    Rx: Stream + Unpin,
{
    type Item = Rx::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().rx.poll_next_unpin(cx)
    }
}
