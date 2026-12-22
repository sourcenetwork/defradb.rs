//! Bearer-token authentication: the one check every surface that takes a
//! token runs (the HTTP API, the P2P management channel, a peer's identity
//! answer, Postgres-wire login), and the one step that turns its caller into
//! the [`RequestContext`](defra_core::RequestContext) every core operation
//! takes, which embedded callers (FFI) use too.

mod authenticate;
mod caller;
mod rejection;
mod verify;

pub use authenticate::{
    authenticate, authenticate_signing_key_only, bearer_of, Authenticated, DelegationCheck,
    NoDelegation,
};
pub use caller::{request_context, unverified_expiry, Caller};
pub use rejection::Rejection;
pub use verify::{verify_bearer, verify_bearer_signing_key_only};
