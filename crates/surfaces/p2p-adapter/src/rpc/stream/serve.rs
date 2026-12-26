//! Serves the streams peers open for subscriptions, the event stream and
//! client signing.

use std::future::Future;
use std::pin::pin;

use async_trait::async_trait;
use db::stream::delivery::{self, DeliveryFrame};
use defra_core::{RequestContext, P2P_API_REFUSED};
use defra_pinc::{InboundStream, ProtocolRecvStream, ProtocolSendStream, StreamHandler};
use futures::future::{select, Either};
use futures::{Stream, StreamExt};
use p2p::transport::PeerId;
use query::txn::WriteOutcome;
use regolith::sync::OnceCell;
use serde::Serialize;

use super::backup_serve;
use super::ending::{ends, TOKEN_EXPIRED};
use super::open::{Entry, Opened, Watch};
use super::sign_serve;
use super::writing::{finish, refuse, write, write_item, Dropped};
use super::StreamOperation;
use crate::rpc::admission::Admission;
use crate::rpc::dispatch::{refused, RpcService};
use crate::rpc::frame::{Call, Failure, Reply};
use crate::rpc::serve::{write_result, RpcSlot, SHUTTING_DOWN};

pub(crate) struct Streams(pub(crate) RpcSlot);

#[async_trait]
impl StreamHandler for Streams {
    async fn handle(&self, stream: &mut InboundStream) {
        let admitted = match self.0.admit() {
            Ok(admitted) => admitted,
            Err(refusal) => {
                let refusal = not_run(refusal, &stream.request);
                stream.request.release();
                let _ = write_result(&mut stream.send, Err(refusal)).await;
                return;
            }
        };
        let (edge, service, admission) = (admitted.edge, &admitted.service, admitted.admission);
        let InboundStream {
            peer,
            request,
            send,
            recv,
            ..
        } = stream;
        let streaming = async {
            if let Err(error) = serve(service, edge, admission, peer, request, send, recv).await {
                tracing::debug!(peer_id = %peer, %error, "a P2P RPC stream was dropped");
            }
        };
        self.0.unless_stopped(streaming).await;
    }
}

/// `failure` as the answer to the stream call `body` holds, which nothing ran:
/// a write is told it did not happen.
fn not_run(failure: Failure, body: &[u8]) -> Failure {
    let wrote = Call::<StreamOperation>::decode(body).is_ok_and(|call| call.operation.may_write());
    unrun(failure, wrote)
}

fn unrun(failure: Failure, wrote: bool) -> Failure {
    Failure {
        outcome: failure.outcome.or(wrote.then_some(WriteOutcome::Aborted)),
        ..failure
    }
}

/// What `work` gives, or `None` when its caller leaves first. A subscription
/// or the event stream sends nothing once it is open, so whatever the caller
/// sends, or closing its side, ends the stream.
async fn unless_left<F>(peer: &PeerId, recv: &mut ProtocolRecvStream, work: F) -> Option<F::Output>
where
    F: Future,
{
    match select(pin!(work), pin!(recv.read_chunk())).await {
        Either::Left((done, _)) => Some(done),
        Either::Right(_) => {
            tracing::debug!(peer_id = %peer, "the caller of a P2P RPC stream left");
            None
        }
    }
}

async fn serve(
    service: &RpcService,
    edge: &edge::Edge,
    admission: &Admission,
    peer: &PeerId,
    request: &mut defra_pinc::ProtocolRequest,
    send: &mut ProtocolSendStream,
    recv: &mut ProtocolRecvStream,
) -> Result<(), Dropped> {
    // The serving rule is asked before the call is read, so a peer that is not
    // served learns nothing of it.
    let call = match service.begin_stream(peer, request, admission).await {
        Ok(call) => call,
        Err(failure) => {
            let failure = not_run(failure, request);
            request.release();
            return refuse(edge, send, failure).await;
        }
    };
    request.release();
    let Call {
        version,
        token,
        txn,
        operation,
    } = call;
    match Entry::from(operation) {
        // A conversation: the caller's own messages are what it reads, so it
        // is not one that ends when the caller says something.
        Entry::Sign(start) => {
            // Taken before any check reads the store, and held until the
            // session is over: the refusal written then is not held up by it.
            let place = match admission.sign(peer) {
                Ok(place) => place,
                Err(failure) => return refuse(edge, send, failure).await,
            };
            match service.open_sign(peer, token.as_deref(), txn, start).await {
                Ok(session) => sign_serve::run(edge, send, recv, session, place).await,
                Err(failure) => {
                    drop(place);
                    refuse(edge, send, unrun(failure, true)).await
                }
            }
        }
        Entry::Backup(operation) => {
            let call = Call {
                version,
                token,
                txn,
                operation,
            };
            backup_serve::run(service, edge, admission, peer, call, send, recv).await
        }
        Entry::Watch(operation) => {
            let call = Call {
                version,
                token,
                txn,
                operation,
            };
            serve_watch(service, edge, peer, call, send, recv).await
        }
    }
}

/// A subscription or the event stream, which sends nothing once it is open,
/// so whatever the caller sends, or closing its side, ends the stream.
async fn serve_watch(
    service: &RpcService,
    edge: &edge::Edge,
    peer: &PeerId,
    call: Call<Watch>,
    send: &mut ProtocolSendStream,
    recv: &mut ProtocolRecvStream,
) -> Result<(), Dropped> {
    // Listening comes before the first look at node access control.
    let watching = service.database.nac_watch();
    let first = watching.as_ref().map(db::nac::NacWatch::listener);
    let opening = service.open_watch(peer, call);
    let opened = match unless_left(peer, recv, opening).await {
        Some(Ok(opened)) => opened,
        Some(Err(failure)) => return refuse(edge, send, failure).await,
        None => return Ok(()),
    };
    let reason = OnceCell::new();
    let context = opened.context().clone();
    let closing = async {
        if let Some(failure) = ends(
            edge,
            &context,
            watching.as_ref(),
            first,
            service.database.options().development,
        )
        .await
        {
            let _ = reason.set(failure);
        }
    };
    let delivered = match opened {
        Opened::Graphql {
            subscription,
            request,
            queries,
        } => {
            let frames = delivery::graphql(subscription, request, closing, queries);
            let deliver = deliver(edge, send, frames, &context, &reason, |response| {
                let errors = response.errors.iter().map(|error| &error.message);
                errors.cloned().collect()
            });
            unless_left(peer, recv, deliver).await
        }
        Opened::Events {
            subscription,
            visibility,
        } => {
            let frames = delivery::events(subscription, closing, visibility);
            let deliver = deliver(edge, send, frames, &context, &reason, |_| Vec::new());
            unless_left(peer, recv, deliver).await
        }
    };
    delivered.unwrap_or(Ok(()))
}

/// What the stream ends with when `errors` came because its caller may no
/// longer be served: a query may meet that before the wait for it does. An
/// expired token is known by its time, whatever text a query gives it.
fn ends_stream(errors: &[String], context: &RequestContext) -> Option<Failure> {
    if errors.iter().any(|error| error == P2P_API_REFUSED) {
        return Some(refused(P2P_API_REFUSED.to_owned()));
    }
    let expired = !errors.is_empty() && !context.authorization_valid_now();
    expired.then(|| Failure::new(403, TOKEN_EXPIRED))
}

/// The texts of the errors an item of a subscription holds.
trait ItemErrors<Item>: Fn(&Item) -> Vec<String> {}

impl<Texts, Item> ItemErrors<Item> for Texts where Texts: Fn(&Item) -> Vec<String> {}

/// Sends `frames` as replies, ending with `Complete`; `errors` are the texts of
/// an item's errors. An error before `Ready` refuses the open, and so does an
/// end, with its reason or that the node stops.
async fn deliver<S, T>(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    frames: S,
    context: &RequestContext,
    reason: &OnceCell<Failure>,
    errors: impl ItemErrors<T>,
) -> Result<(), Dropped>
where
    S: Stream<Item = DeliveryFrame<T>>,
    T: Serialize,
{
    let mut frames = pin!(frames);
    let mut open = false;
    while let Some(frame) = frames.next().await {
        match frame {
            DeliveryFrame::Ready => {
                open = true;
                write(edge, send, &Reply::Ready).await?;
            }
            DeliveryFrame::Data(item) | DeliveryFrame::Error(item) => {
                let mut errors = errors(&item);
                if !open {
                    if let Some(failure) = ends_stream(&errors, context) {
                        return refuse(edge, send, failure).await;
                    }
                    let text = match errors.is_empty() {
                        true => "the subscription is refused".to_owned(),
                        false => errors.swap_remove(0),
                    };
                    return refuse(edge, send, refused(text)).await;
                }
                if let Some(failure) = ends_stream(&errors, context) {
                    write(edge, send, &Reply::Error(failure)).await?;
                    write(edge, send, &Reply::Complete).await?;
                    return finish(edge, send).await;
                }
                write_item(edge, send, &item).await?;
            }
            DeliveryFrame::ResyncRequired => write(edge, send, &Reply::ResyncRequired).await?,
            DeliveryFrame::Complete if !open => {
                let stops = || Failure::new(503, SHUTTING_DOWN);
                return refuse(edge, send, reason.get().cloned().unwrap_or_else(stops)).await;
            }
            DeliveryFrame::Complete => {
                if let Some(failure) = reason.get() {
                    write(edge, send, &Reply::Error(failure.clone())).await?;
                }
                write(edge, send, &Reply::Complete).await?;
                return finish(edge, send).await;
            }
        }
    }
    Err(Dropped::Cut)
}

#[cfg(test)]
#[path = "serve_tests.rs"]
mod tests;
