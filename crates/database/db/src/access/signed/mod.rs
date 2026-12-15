//! Signed, content-addressed records: a body and its author's signature over
//! the body's DAG-CBOR encoding, identified by the CID of the whole record.
//! Policy revisions and collection versions are such records, so a node can
//! store them as blocks and another node can check who wrote them.

mod error;
mod record;
mod signer;

pub use error::SignedError;
pub use record::{signature_request, Signed};
pub use signer::Signer;
