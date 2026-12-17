//! A connection's life: TLS negotiation (SSLRequest or direct TLS) and the
//! startup, all within one time limit, then each
//! frontend message handed to pgwire's handlers, with pgwire's state
//! machine and error recovery, until either side closes the connection or
//! the server's edge stops accepting: then a connection waiting for its
//! next message closes at once, one handling a message finishes it (a copy,
//! until it ends) and closes.

use std::future::Future;
use std::io;
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::time::Duration;

use edge::Edge;
use futures::SinkExt;
use net::tls::TlsAcceptor;
use nuclei::time::{timeout_at, Instant};
use pgwire::api::auth::StartupHandler;
use pgwire::api::cancel::CancelHandler;
use pgwire::api::copy::CopyHandler;
use pgwire::api::query::{send_ready_for_query, ExtendedQueryHandler, SimpleQueryHandler};
use pgwire::api::{ClientInfo, ErrorHandler, PgWireConnectionState, PgWireServerHandlers};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::response::{GssEncResponse, ReadyForQuery, SslResponse, TransactionStatus};
use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage, SslNegotiationMetaMessage};

use super::connection::Connection;

/// How long a client may take from connecting to the end of its startup.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// The first byte of a TLS ClientHello, for a client that starts TLS directly.
const TLS_HANDSHAKE: u8 = 0x16;

/// Serves one client connection with `handlers` until either side closes
/// it, or `edge` stops accepting and the message in progress is done.
pub async fn serve<H>(
    socket: nuclei::net::TcpStream,
    peer: std::net::SocketAddr,
    handlers: H,
    edge: Edge,
) -> crate::Result<()>
where
    H: PgWireServerHandlers,
{
    serve_with_tls(socket, peer, handlers, edge, None, false).await
}

/// [`serve`] with optional TLS and a setting that refuses plaintext clients.
pub async fn serve_with_tls<H>(
    socket: nuclei::net::TcpStream,
    peer: std::net::SocketAddr,
    handlers: H,
    edge: Edge,
    tls: Option<TlsAcceptor>,
    require_tls: bool,
) -> crate::Result<()>
where
    H: PgWireServerHandlers,
{
    socket.get_ref().set_nodelay(true)?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut first = [0u8; 1];
    let mut closing = pin!(edge.closing());
    let Some(Ok(peeked)) = unless_closing(
        closing.as_mut(),
        timeout_at(deadline, socket.peek(&mut first)),
    )
    .await
    else {
        return Ok(());
    };
    if peeked? == 1 && first[0] == TLS_HANDSHAKE {
        let Some(acceptor) = tls.as_ref() else {
            return Ok(());
        };
        let Some(Ok(Ok(socket))) = unless_closing(
            closing.as_mut(),
            timeout_at(deadline, acceptor.accept(socket)),
        )
        .await
        else {
            return Ok(());
        };
        let connection = Connection::tls(socket, peer);
        return Ok(run(
            connection,
            deadline,
            &edge,
            closing,
            handlers.startup_handler(),
            handlers.simple_query_handler(),
            handlers.extended_query_handler(),
            handlers.copy_handler(),
            handlers.cancel_handler(),
            handlers.error_handler(),
        )
        .await?);
    }

    let connection = Connection::new(socket, peer);
    let Some(connection) = unless_closing(
        closing.as_mut(),
        negotiate_tls(connection, tls.as_ref(), require_tls, peer, deadline),
    )
    .await
    else {
        return Ok(());
    };
    let Some(connection) = connection? else {
        return Ok(());
    };
    Ok(run(
        connection,
        deadline,
        &edge,
        closing,
        handlers.startup_handler(),
        handlers.simple_query_handler(),
        handlers.extended_query_handler(),
        handlers.copy_handler(),
        handlers.cancel_handler(),
        handlers.error_handler(),
    )
    .await?)
}

#[allow(clippy::too_many_arguments)]
async fn run<G, A, Q, EQ, C, CR, E>(
    mut connection: Connection<EQ::Statement>,
    deadline: Instant,
    edge: &Edge,
    mut closing: Pin<&mut G>,
    startup: Arc<A>,
    simple: Arc<Q>,
    extended: Arc<EQ>,
    copy: Arc<C>,
    cancel: Arc<CR>,
    errors: Arc<E>,
) -> io::Result<()>
where
    G: Future<Output = ()>,
    A: StartupHandler,
    Q: SimpleQueryHandler,
    EQ: ExtendedQueryHandler,
    EQ::Statement: Clone + Send + Sync,
    C: CopyHandler,
    CR: CancelHandler,
    E: ErrorHandler,
{
    connection.set_state(PgWireConnectionState::AwaitingStartup);

    loop {
        let starting = matches!(
            connection.state(),
            PgWireConnectionState::AwaitingStartup
                | PgWireConnectionState::AuthenticationInProgress
        );
        let copying = matches!(connection.state(), PgWireConnectionState::CopyInProgress(_));
        let message = if starting {
            unless_closing(closing.as_mut(), timeout_at(deadline, connection.next()))
                .await
                .and_then(Result::ok)
                .flatten()
        } else if copying {
            connection.next().await
        } else {
            unless_closing(closing.as_mut(), connection.next())
                .await
                .flatten()
        };
        let Some(Ok(message)) = message else {
            return Ok(());
        };
        let extended_query = match connection.state() {
            PgWireConnectionState::CopyInProgress(extended_query) => extended_query,
            _ => message.is_extended_query(),
        };
        let handled = dispatch(
            message,
            &mut connection,
            startup.as_ref(),
            simple.as_ref(),
            extended.as_ref(),
            copy.as_ref(),
            cancel.as_ref(),
        )
        .await;
        if let Err(mut error) = handled {
            errors.on_error(&connection, &mut error);
            report(&mut connection, error, extended_query).await?;
        }
        if connection.is_closed() {
            return Ok(());
        }
        if edge.is_closed()
            && !matches!(connection.state(), PgWireConnectionState::CopyInProgress(_))
        {
            connection.close().await?;
            return Ok(());
        }
    }
}

/// `work`'s output, or `None` once `closing` completes first.
async fn unless_closing<G, T>(closing: Pin<&mut G>, work: impl Future<Output = T>) -> Option<T>
where
    G: Future<Output = ()>,
{
    let mut closing = closing;
    nuclei::select! {
        output = work => Some(output),
        () = closing.as_mut() => None,
    }
}

/// Upgrades an SSLRequest to TLS and refuses GSS encryption requests. The
/// first packet that is neither (the startup, or a cancel request) stays
/// unread. `None` when the client closed the connection or TLS is required
/// and the client tried to continue in plaintext.
async fn negotiate_tls<S>(
    mut connection: Connection<S>,
    tls: Option<&TlsAcceptor>,
    require_tls: bool,
    peer: std::net::SocketAddr,
    deadline: Instant,
) -> io::Result<Option<Connection<S>>> {
    loop {
        let message = match timeout_at(deadline, connection.next()).await {
            Ok(Some(message)) => message,
            Ok(None) | Err(_) => return Ok(None),
        };
        match message {
            Ok(PgWireFrontendMessage::SslNegotiation(SslNegotiationMetaMessage::PostgresSsl(
                _,
            ))) => {
                let Some(acceptor) = tls else {
                    connection
                        .send(PgWireBackendMessage::SslResponse(SslResponse::Refuse))
                        .await?;
                    connection.flush().await?;
                    continue;
                };
                connection
                    .send(PgWireBackendMessage::SslResponse(SslResponse::Accept))
                    .await?;
                connection.flush().await?;
                let Some(plain) = connection.into_plain() else {
                    return Err(io::Error::other("TLS is already active on this connection"));
                };
                let Ok(Ok(socket)) = timeout_at(deadline, acceptor.accept(plain)).await else {
                    return Ok(None);
                };
                return Ok(Some(Connection::tls(socket, peer)));
            }
            Ok(PgWireFrontendMessage::SslNegotiation(SslNegotiationMetaMessage::PostgresGss(
                _,
            ))) => {
                connection
                    .send(PgWireBackendMessage::GssEncResponse(GssEncResponse::Refuse))
                    .await?;
                connection.flush().await?;
            }
            Ok(_) => break,
            Err(error) => return Err(io::Error::other(error)),
        }
    }
    if require_tls && !connection.is_secure() {
        let info = ErrorInfo::new(
            "FATAL".to_owned(),
            "28000".to_owned(),
            "TLS is required on this Postgres endpoint".to_owned(),
        );
        connection
            .send(PgWireBackendMessage::ErrorResponse(info.into()))
            .await?;
        connection.flush().await?;
        connection.close().await?;
        return Ok(None);
    }
    Ok(Some(connection))
}

/// One frontend message through pgwire's handlers, by connection state.
async fn dispatch<S, A, Q, EQ, C, CR>(
    message: PgWireFrontendMessage,
    connection: &mut Connection<S>,
    startup: &A,
    simple: &Q,
    extended: &EQ,
    copy: &C,
    cancel: &CR,
) -> PgWireResult<()>
where
    S: Clone + Send + Sync,
    A: StartupHandler,
    Q: SimpleQueryHandler,
    EQ: ExtendedQueryHandler<Statement = S>,
    C: CopyHandler,
    CR: CancelHandler,
{
    if let PgWireFrontendMessage::CancelRequest(request) = message {
        cancel.on_cancel_request(request).await;
        connection.close().await?;
        return Ok(());
    }
    match connection.state() {
        PgWireConnectionState::AwaitingStartup
        | PgWireConnectionState::AuthenticationInProgress => {
            startup.on_startup(connection, message).await?;
        }
        PgWireConnectionState::AwaitingSync => {
            if let PgWireFrontendMessage::Sync(sync) = message {
                extended.on_sync(connection, sync).await?;
                connection.set_state(PgWireConnectionState::ReadyForQuery);
            }
        }
        PgWireConnectionState::CopyInProgress(extended_query) => match message {
            PgWireFrontendMessage::CopyData(data) => copy.on_copy_data(connection, data).await?,
            PgWireFrontendMessage::CopyDone(done) => {
                let result = copy.on_copy_done(connection, done).await;
                // The copy ends here, before an error is reported. A copy
                // begun by a simple query is answered now; in the extended
                // protocol the Sync that follows reaches on_sync and answers.
                connection.set_state(PgWireConnectionState::ReadyForQuery);
                result?;
                if !extended_query {
                    send_ready_for_query(connection, TransactionStatus::Idle).await?;
                }
            }
            PgWireFrontendMessage::CopyFail(fail) => {
                let error = copy.on_copy_fail(connection, fail).await;
                if !extended_query {
                    connection.set_state(PgWireConnectionState::ReadyForQuery);
                }
                return Err(error);
            }
            _ => {}
        },
        _ => match message {
            PgWireFrontendMessage::Query(query) => simple.on_query(connection, query).await?,
            PgWireFrontendMessage::Parse(parse) => extended.on_parse(connection, parse).await?,
            PgWireFrontendMessage::Bind(bind) => extended.on_bind(connection, bind).await?,
            PgWireFrontendMessage::Execute(execute) => {
                extended.on_execute(connection, execute).await?
            }
            PgWireFrontendMessage::Describe(describe) => {
                extended.on_describe(connection, describe).await?
            }
            PgWireFrontendMessage::Flush(flush) => extended.on_flush(connection, flush).await?,
            PgWireFrontendMessage::Sync(sync) => extended.on_sync(connection, sync).await?,
            PgWireFrontendMessage::Close(close) => extended.on_close(connection, close).await?,
            _ => {}
        },
    }
    Ok(())
}

/// Reports `error` to the client: after an error in the extended protocol
/// messages are skipped until a Sync, otherwise the client is ready for its
/// next query at once. A fatal error closes the connection.
async fn report<S>(
    connection: &mut Connection<S>,
    error: PgWireError,
    wait_for_sync: bool,
) -> io::Result<()> {
    let info: ErrorInfo = error.into();
    let fatal = info.is_fatal();
    connection
        .send(PgWireBackendMessage::ErrorResponse(info.into()))
        .await?;
    let status = connection.transaction_status().to_error_state();
    connection.set_transaction_status(status);
    if wait_for_sync {
        connection.set_state(PgWireConnectionState::AwaitingSync);
    } else {
        connection.set_state(PgWireConnectionState::ReadyForQuery);
        connection
            .feed(PgWireBackendMessage::ReadyForQuery(ReadyForQuery::new(
                status,
            )))
            .await?;
    }
    connection.flush().await?;
    if fatal {
        connection.close().await?;
    }
    Ok(())
}
