//! The end of a delivery stream at shutdown.

use std::future::Future;
use std::pin::{pin, Pin};

use futures::future::{select, Either};

/// `wait`'s output, or `None` once `closing` completes, which wins a tie.
///
/// A subscription's delivery has no end of its own: a server's graceful
/// shutdown would wait for it until the drain's deadline. A stream that makes
/// every wait (its next item, a query, a visibility check) through this, with
/// its surface's closing signal, ends instead as soon as the surface stops
/// admitting requests (proofs/tla/ServerDrain.tla EndStream,
/// proofs/tla/DeliveryFrames.tla EndOnClose). The race is only a tie: an answer
/// that is already ready both wins the `select` and counts before closing, so
/// it may still send its data, and `EndOnClose` ends the stream right after
/// (proofs/tla/DeliveryFrames.tla Answer, EndOnClose; the Lean
/// `DeliveryFrameOrder.closing_ends_live`). `closing` must not be polled again
/// once it completed.
pub async fn unless_closing<C, F, T>(closing: Pin<&mut C>, wait: F) -> Option<T>
where
    C: Future<Output = ()>,
    F: Future<Output = T>,
{
    match select(closing, pin!(wait)).await {
        Either::Left(((), _)) => None,
        Either::Right((output, _)) => Some(output),
    }
}

/// `next`'s item, or `None` once `closing` completes or `next` ends; see
/// [`unless_closing`].
pub async fn next_unless_closing<C, F, T>(closing: Pin<&mut C>, next: F) -> Option<T>
where
    C: Future<Output = ()>,
    F: Future<Output = Option<T>>,
{
    unless_closing(closing, next).await.flatten()
}
