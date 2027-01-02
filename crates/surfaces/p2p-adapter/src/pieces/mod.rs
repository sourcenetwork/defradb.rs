//! Serving and fetching the pieces of large Blob values.

mod client;
mod message;
mod server;

mod handler;

#[cfg(test)]
mod server_tests;

pub(crate) use client::{PieceSupply, PincLink};
pub(crate) use handler::registration;
pub(crate) use message::PATIENCE;
pub use message::{PieceReply, PieceRequest, Want, PROTOCOL};
pub(crate) use server::PieceServer;
