//! HTTP, TLS and gRPC on nuclei sockets.
//!
//! - [`rt`]: hyper's runtime hooks on nuclei: an I/O adapter, an executor
//!   and a timer.
//! - [`tls`]: rustls over nuclei streams, with hybrid key exchange.
//! - [`server`]: the accept loop that serves a tower service over HTTP/1,
//!   and HTTP/2 too with the `http2` feature, plain or over TLS.
//! - [`http`]: the HTTP client: pooled connections, HTTP/2 by ALPN with
//!   the `http2` feature, TLS with the system's root certificates, the
//!   system's proxies, redirects.
//! - [`grpc`]: the HTTP/2 channel tonic's generated clients run on.
//! - [`connect`]: a client connection for a protocol spoken over a socket
//!   directly, such as a WebSocket.
//!
//! Every connection is a nuclei socket. Tasks are spawned on the network
//! edge (`edge::Edge`) each server, client and channel is given; nothing
//! here starts a runtime or needs a tokio one.

#![cfg(not(target_arch = "wasm32"))]

#[cfg(feature = "connect")]
mod connect;
mod error;
#[cfg(feature = "grpc")]
pub mod grpc;
#[cfg(feature = "client")]
pub mod http;
#[cfg(any(feature = "client", feature = "server"))]
pub mod rt;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "connect")]
mod stream;
pub mod tls;

#[cfg(feature = "connect")]
pub use connect::connect;
#[cfg(feature = "connect")]
pub use connect::error::ConnectError;
#[cfg(feature = "client")]
pub use connect::{Resolve, ResolveFuture};
pub use error::{Error, Result};
#[cfg(feature = "connect")]
pub use stream::ClientStream;

/// An error of any kind a connector or a body may give.
#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        erased_error_signature,
        reason = "hyper and tonic require Into<BoxError> conversion bounds; our error values stay typed"
    )
)]
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
