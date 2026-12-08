//! Delivery frames as Server-Sent Events.

use std::convert::Infallible;

use axum::response::sse::{Event, Sse};
use db::stream::delivery::DeliveryFrame;
use futures::{Stream, StreamExt};
use serde::Serialize;

/// `frames` as an SSE response: `event: next` with the JSON of each data or
/// error frame, and `event: complete` with `{}` last. Ready and
/// resync-required have no SSE event: a resync ends the stream, and the
/// client reopens it.
pub(crate) fn sse<S, T>(frames: S) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    S: Stream<Item = DeliveryFrame<T>> + Send + 'static,
    T: Serialize + Send + 'static,
{
    Sse::new(async_stream::stream! {
        let mut frames = std::pin::pin!(frames);
        while let Some(frame) = frames.next().await {
            let item = match frame {
                DeliveryFrame::Data(item) | DeliveryFrame::Error(item) => item,
                DeliveryFrame::Ready | DeliveryFrame::ResyncRequired => continue,
                DeliveryFrame::Complete => break,
            };
            match serde_json::to_string(&item) {
                Ok(json) => yield Ok(Event::default().event("next").data(json)),
                Err(error) => {
                    tracing::warn!(%error, "failed to serialize a subscription frame");
                    break;
                }
            }
        }
        yield Ok(Event::default().event("complete").data("{}"));
    })
}
