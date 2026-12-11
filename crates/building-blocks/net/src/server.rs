//! The accept loop: a tower service served over HTTP/1 on a nuclei
//! listener, plain or over TLS, and over HTTP/2 too with the `http2`
//! feature.
//!
//! Each connection runs as a task the server owns. Once the server's edge
//! stops accepting, the loop stops accepting too, every connection finishes
//! the requests in flight and closes (an idle keep-alive one at once), and
//! the server returns. When the server future is dropped, its connections
//! end with it.

use std::future::Future;
use std::io;
use std::pin::{pin, Pin};
use std::time::Duration;

use edge::{Edge, TaskSet};
use http::{Request, Response};
use hyper::body::Incoming;
#[cfg(feature = "http2")]
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use nuclei::net::{TcpListener, TcpStream};
use tower_service::Service;

#[cfg(feature = "http2")]
use crate::rt::Executor;
use crate::rt::{Io, Timer};
use crate::tls::TlsAcceptor;
use crate::BoxError;

/// How long a client may take to finish its TLS handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// How long the loop waits after an accept fails for want of resources
/// (descriptors, memory) before it accepts again.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Serves `service` on every connection `listener` accepts, each one a task
/// on `edge`, until `edge` stops accepting and the connections finished, or
/// the returned future is dropped. With `tls`, each connection first
/// completes a TLS handshake, and ALPN picks HTTP/2 or HTTP/1.1 (the
/// `http2` feature offers `h2`; without it only HTTP/1.1 does); without
/// TLS, the protocol is read from the connection's first bytes.
pub async fn serve<S, B>(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    service: S,
    edge: Edge,
) -> crate::Result<()>
where
    S: Service<Request<Incoming>, Response = Response<B>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<BoxError>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<BoxError>,
{
    let mut connections = TaskSet::new(edge.clone());
    let mut closing = pin!(edge.closing());
    loop {
        let accepted = nuclei::select! {
            accepted = listener.accept() => accepted,
            Some(_) = connections.join_next() => continue,
            () = closing.as_mut() => break,
        };
        let stream = match accepted {
            Ok((stream, _peer)) => stream,
            Err(error) if is_connection_error(&error) => continue,
            Err(error) => {
                tracing::warn!(%error, "accepting a connection failed; retrying shortly");
                nuclei::time::sleep(ACCEPT_BACKOFF).await;
                continue;
            }
        };
        if let Err(error) = stream.get_ref().set_nodelay(true) {
            tracing::debug!(%error, "could not disable Nagle's algorithm on a connection");
        }
        connections.spawn(serve_connection(
            stream,
            tls.clone(),
            service.clone(),
            edge.clone(),
        ));
    }
    while connections.join_next().await.is_some() {}
    Ok(())
}

async fn serve_connection<S, B>(stream: TcpStream, tls: Option<TlsAcceptor>, service: S, edge: Edge)
where
    S: Service<Request<Incoming>, Response = Response<B>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<BoxError>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<BoxError>,
{
    let service = TowerToHyperService::new(service);
    match tls {
        None => serve_io(Io::new(stream), service, &edge).await,
        Some(acceptor) => match nuclei::time::timeout(HANDSHAKE, acceptor.accept(stream)).await {
            Ok(Ok(tls)) => serve_io(Io::new(tls), service, &edge).await,
            Ok(Err(error)) => tracing::debug!(%error, "TLS handshake failed"),
            Err(_) => tracing::debug!("TLS handshake timed out"),
        },
    }
}

#[cfg(feature = "http2")]
async fn serve_io<I, S, B>(io: I, service: TowerToHyperService<S>, edge: &Edge)
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
    S: Service<Request<Incoming>, Response = Response<B>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<BoxError>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<BoxError>,
{
    let mut builder = auto::Builder::new(Executor::new(edge.clone()));
    builder.http1().timer(Timer);
    builder.http2().timer(Timer);
    let connection = builder.serve_connection_with_upgrades(io, service);
    if let Err(error) = until_closing(
        connection,
        edge,
        auto::UpgradeableConnection::graceful_shutdown,
    )
    .await
    {
        tracing::debug!(%error, "HTTP connection ended with an error");
    }
}

#[cfg(not(feature = "http2"))]
async fn serve_io<I, S, B>(io: I, service: TowerToHyperService<S>, edge: &Edge)
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
    S: Service<Request<Incoming>, Response = Response<B>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<BoxError>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<BoxError>,
{
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder.timer(Timer);
    let connection = builder.serve_connection(io, service).with_upgrades();
    if let Err(error) = until_closing(
        connection,
        edge,
        hyper::server::conn::http1::UpgradeableConnection::graceful_shutdown,
    )
    .await
    {
        tracing::debug!(%error, "HTTP connection ended with an error");
    }
}

/// `connection` served to its end; once `edge` stops accepting, `finish` asks
/// it to end the requests in flight and close.
async fn until_closing<C>(connection: C, edge: &Edge, finish: FinishConnection<C>) -> C::Output
where
    C: Future,
{
    let mut connection = pin!(connection);
    nuclei::select! {
        served = connection.as_mut() => return served,
        () = edge.closing() => {}
    }
    finish(connection.as_mut());
    connection.await
}

/// An accept error that concerns only the connection being accepted.
fn is_connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

type FinishConnection<C> = fn(Pin<&mut C>);
