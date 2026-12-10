//! HTTP, TLS and gRPC on nuclei sockets.
//!
//! - [`rt`]: hyper's runtime hooks on nuclei: an I/O adapter, an executor
//!   and a timer.
//! - [`tls`]: rustls over nuclei streams, with hybrid key exchange.
//! - [`server`]: the accept loop that serves a tower service over HTTP/1
//!   and HTTP/2, plain or over TLS.
//! - [`http`]: the HTTP client: pooled connections, HTTP/2 by ALPN, TLS
//!   with the system's root certificates, the system's proxies, redirects.
//! - [`grpc`]: the HTTP/2 channel tonic's generated clients run on.
//! - [`connect`]: a client connection for a protocol spoken over a socket
//!   directly, such as a WebSocket.
//!
//! Every connection is a nuclei socket. Tasks are spawned on the network
//! edge (`edge::Edge`) each server, client and channel is given; nothing
//! here starts a runtime or needs a tokio one.

#![cfg(not(target_arch = "wasm32"))]

mod connect;
mod error;
pub mod grpc;
pub mod http;
pub mod rt;
pub mod server;
mod stream;
pub mod tls;

pub use connect::error::ConnectError;
pub use connect::{connect, Resolve, ResolveFuture};
pub use error::{Error, Result};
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
