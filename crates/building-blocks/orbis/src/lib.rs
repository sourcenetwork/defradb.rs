//! Orbis integration for DefraDB
//!
//! Provides a gRPC client for delegating document signing to an Orbis ring's
//! threshold BLS signing service.

mod client;
mod error;

pub mod proto {
    tonic::include_proto!("orbis.v0.sign");
}

pub use client::{OrbisClient, OrbisClientError};
pub use error::{Error, Result};
