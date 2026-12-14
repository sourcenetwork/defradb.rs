//! The hub's stream carriers: its `--ws` and `--tcp` listeners, and what
//! pinc's relay role takes from them.
//!
//! A member opens a WebSocket carrier with an HTTP/1.1 `GET` and gets RFC
//! 6455's `101`; pinc then frames the stream itself. A `--tcp` listener
//! serves that same framing over the bare stream, so it reads nothing from a
//! connection and hands it on as `CarrierKind::Tcp` as it arrived. A
//! WebSocket listener in the clear also serves a TCP carrier: a peer that
//! sends anything but `GET ` keeps its bytes and is handed on as
//! `CarrierKind::Tcp`. A listener behind TLS
//! (`--ws-tls-cert`/`--ws-tls-key`) serves WebSocket carriers only, since a
//! TLS stream cannot give back the bytes a protocol test would read.
//!
//! Every accepted stream goes to pinc through a bounded queue
//! ([`ACCEPT_BACKLOG`]): a member that connects faster than the relay takes
//! its streams waits on the operating system's backlog, never on this
//! process's memory. [`accept_until`] ends on `edge.closing()`, as every
//! accept loop of ours does.

use std::cell::RefCell;
use std::future::poll_fn;
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use pinc::relay::Carriers;

use net::tls::TlsAcceptor;

use super::carrier_stream::{
    answer_upgrade, set_nodelay, CarrierStream, HANDSHAKE_TIMEOUT, WS_OPENING,
};

/// The streams accepted and not yet taken by the relay.
const ACCEPT_BACKLOG: usize = 32;

/// The handshakes a listener may have in flight at once. A client that
/// connects and then sends nothing holds a slot for [`HANDSHAKE_TIMEOUT`],
/// never the listener itself, so a handful of silent clients cannot keep a
/// member from being served, and cannot grow handshake work without bound.
const MAX_HANDSHAKES: usize = 32;

/// How long a listener waits after a refused `accept` before trying again.
/// A refusal that is not a closed listener is a transient resource error
/// (descriptor exhaustion, most often), and the readiness backend can report
/// one without suspending: retrying at once would spin on the edge thread.
const ACCEPT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

/// What a listener serves: a WebSocket carrier, told by the connection's
/// opening bytes, or a plain TCP one that needs no reading at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Serves {
    /// `--ws`: a `GET ` is answered with the upgrade, anything else is a TCP
    /// carrier, and with TLS only a WebSocket is served.
    WebSocket,
    /// `--tcp`: pinc's framing over the bare stream, from the first byte.
    Tcp,
}

/// A stream a listener accepted, with how its bytes are framed.
pub(super) struct Accepted {
    stream: CarrierStream,
    kind: pinc::CarrierKind,
}

/// The relay's word for a socket that failed.
fn socket_failed(_: io::Error) -> pinc::Error {
    pinc::Error::new(pinc::ErrorKind::Unreachable, "the carrier's socket failed")
}

/// The hub's carriers as pinc's closures, over the listener's queue.
pub(super) struct HubCarriers {
    accepted: Rc<RefCell<nuclei::sync::local::mpsc::Receiver<Accepted>>>,
    opened: Arc<AtomicU64>,
}

impl HubCarriers {
    /// The carriers, and the sender a listener pushes accepted streams on.
    /// `opened` counts the streams pinc took from the listeners: how many
    /// carriers this hub actually served.
    pub(super) fn new(
        opened: Arc<AtomicU64>,
    ) -> (Self, nuclei::sync::local::mpsc::Sender<Accepted>) {
        let (tx, rx) = nuclei::sync::local::mpsc::channel(ACCEPT_BACKLOG);
        (
            Self {
                accepted: Rc::new(RefCell::new(rx)),
                opened,
            },
            tx,
        )
    }

    /// The carriers in the shape pinc's relay role takes: the accept waits
    /// for a listener's next stream, and no peer relay is dialled, because
    /// the hub lists none.
    pub(super) fn carrier_fns(self) -> impl Carriers<Stream = CarrierStream> {
        let accepted = self.accepted;
        let opened = self.opened;
        let accept = async move || -> pinc::Result<(CarrierStream, pinc::CarrierKind)> {
            let next = poll_fn(|cx| accepted.borrow_mut().poll_recv(cx)).await;
            match next {
                Some(Accepted { stream, kind }) => {
                    opened.fetch_add(1, Ordering::Relaxed);
                    Ok((stream, kind))
                }
                None => Err(pinc::Error::new(
                    pinc::ErrorKind::Shutdown,
                    "the hub's carrier listeners stopped",
                )),
            }
        };
        let open =
            async |_: &pinc::relay::Peer, _: pinc::CarrierKind| -> pinc::Result<CarrierStream> {
                Err(pinc::Error::new(
                    pinc::ErrorKind::Unreachable,
                    "this hub opens no carriers",
                ))
            };
        let read =
            async |stream: &CarrierStream, mut buf: Vec<u8>| -> (pinc::Result<usize>, Vec<u8>) {
                let read = stream.read(&mut buf).await.map_err(socket_failed);
                (read, buf)
            };
        let write = async |stream: &CarrierStream,
                           buf: Vec<u8>,
                           from: usize|
               -> (pinc::Result<usize>, Vec<u8>) {
            let slice = buf.get(from..).unwrap_or_default();
            let wrote = stream.write(slice).await.map_err(socket_failed);
            (wrote, buf)
        };
        let close = async |stream: CarrierStream| stream.shutdown().await;
        pinc::relay::CarrierFns::new(accept, open, read, write, close)
    }
}

/// Accept every connection `listener` takes until `edge` stops accepting,
/// handing each to `tx` once it said what it is, and ending on
/// `edge.closing()`.
///
/// A [`Serves::Tcp`] listener hands each connection on untouched. Otherwise
/// the connection has to name its protocol, and with `tls` it first completes
/// its TLS handshake under [`HANDSHAKE_TIMEOUT`], after which WebSocket
/// carriers are all that listener serves.
pub(super) async fn accept_until(
    listener: nuclei::net::TcpListener,
    serves: Serves,
    tls: Option<TlsAcceptor>,
    tx: nuclei::sync::local::mpsc::Sender<Accepted>,
    edge: edge::Edge,
) {
    let mut closing = std::pin::pin!(edge.closing());
    // Room for one handshake per slot. A full set parks the listener at the
    // `permit` await, which ends with the edge like every wait here, rather
    // than at a handshake that may never finish.
    let slots = Arc::new(regolith::sync::Semaphore::new(MAX_HANDSHAKES));
    loop {
        let accepted = nuclei::select! {
            accepted = listener.accept() => accepted,
            () = closing.as_mut() => break,
        };
        let socket = match accepted {
            Ok((socket, peer)) => {
                tracing::debug!(%peer, "pinc hub carrier connected");
                set_nodelay(&socket);
                socket
            }
            Err(error) => {
                tracing::debug!(%error, "pinc hub carrier accept failed");
                // The wait ends with the edge too, as everywhere else here.
                nuclei::select! {
                    () = nuclei::time::sleep(ACCEPT_BACKOFF) => continue,
                    () = closing.as_mut() => break,
                }
            }
        };
        let permit = nuclei::select! {
            permit = slots.clone().acquire_owned(1) => permit,
            () = closing.as_mut() => break,
        };
        // The handshake runs beside this loop, so a client that connects and
        // then stalls delays nothing but its own slot. Both it and the loop
        // end with the edge, and the queue bound still applies: a slow relay
        // parks the handshake at `tx.send`, not the listener.
        let tls = tls.clone();
        let tx = tx.clone();
        #[allow(clippy::disallowed_methods)]
        nuclei::spawn_local(async move {
            let _permit = permit;
            let (stream, kind) = match serves {
                // pinc frames a TCP carrier from its first byte: nothing here
                // may read one first, and no TLS stands in front of it.
                Serves::Tcp => (CarrierStream::plain(socket), pinc::CarrierKind::Tcp),
                Serves::WebSocket => {
                    let Some(stream) = tls_stream(&tls, socket).await else {
                        return;
                    };
                    // The whole upgrade is bounded, not only the opening read:
                    // a client that sends `GET ` and then stalls cannot hold
                    // its slot past it.
                    let kind = match nuclei::time::timeout(
                        HANDSHAKE_TIMEOUT,
                        opening_turn(&stream, tls.is_some()),
                    )
                    .await
                    {
                        Ok(Some(kind)) => kind,
                        Ok(None) => return,
                        Err(_) => {
                            tracing::debug!("a carrier did not finish its upgrade in time");
                            return;
                        }
                    };
                    (stream, kind)
                }
            };
            if tx.send(Accepted { stream, kind }).await.is_err() {
                tracing::debug!("pinc hub carrier queue closed before a carrier reached the relay");
            }
        })
        .detach();
    }
}

/// The TLS handshake a [`Serves::WebSocket`] listener answers before it reads
/// a carrier's opening bytes, or the plain stream when it has no acceptor.
/// `None` when the handshake failed or timed out.
async fn tls_stream(
    tls: &Option<TlsAcceptor>,
    socket: nuclei::net::TcpStream,
) -> Option<CarrierStream> {
    let Some(acceptor) = tls else {
        return Some(CarrierStream::plain(socket));
    };
    match nuclei::time::timeout(HANDSHAKE_TIMEOUT, acceptor.clone().accept(socket)).await {
        Ok(Ok(stream)) => Some(CarrierStream::server_tls(stream)),
        Ok(Err(error)) => {
            tracing::debug!(%error, "a carrier's TLS handshake failed");
            None
        }
        Err(_) => {
            tracing::debug!("a carrier's TLS handshake timed out");
            None
        }
    }
}

/// What a just-accepted stream is, once it has said so: a WebSocket when it
/// opens with `GET ` and its upgrade is answered, a TCP carrier when it sent
/// anything else and no TLS stood in front, and `None` when it is neither.
async fn opening_turn(stream: &CarrierStream, tls: bool) -> Option<pinc::CarrierKind> {
    let opening = match nuclei::time::timeout(HANDSHAKE_TIMEOUT, read_opening(stream)).await {
        Ok(Ok(opening)) => opening,
        Ok(Err(error)) => {
            tracing::debug!(%error, "a carrier sent no handshake");
            return None;
        }
        Err(_) => {
            tracing::debug!("a carrier sent no handshake in time");
            return None;
        }
    };
    if opening != WS_OPENING {
        return match tls {
            true => {
                tracing::debug!("a TLS carrier sent something other than a WebSocket request");
                None
            }
            false => {
                stream.push_back(&opening);
                Some(pinc::CarrierKind::Tcp)
            }
        };
    }
    match answer_upgrade(stream, &opening).await {
        Ok(()) => Some(pinc::CarrierKind::Ws),
        Err(error) => {
            tracing::debug!(%error, "a carrier's WebSocket upgrade failed");
            None
        }
    }
}

/// The first bytes a carrier sent: [`WS_OPENING`] for a WebSocket request,
/// anything else for another protocol. A short read is joined to the next
/// one, so a slow peer still names its protocol.
async fn read_opening(stream: &CarrierStream) -> io::Result<[u8; 4]> {
    let mut opening = [0u8; 4];
    let mut read = 0;
    while read < opening.len() {
        let got = stream
            .read(opening.get_mut(read..).unwrap_or_default())
            .await?;
        if got == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the carrier closed before it named a protocol",
            ));
        }
        read += got;
    }
    Ok(opening)
}
