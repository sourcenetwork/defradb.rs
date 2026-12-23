use defra_core::RequestContext;

use crate::Did;

/// A caller a credential proved, and when that proof runs out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub did: Did,
    /// The Unix second the credential expires at.
    pub expires_at: u64,
}

impl Caller {
    /// The context a request this caller made with `bearer` acts in.
    pub fn context(&self, bearer: &str) -> RequestContext {
        request_context(Some(&self.did), Some(bearer), Some(self.expires_at))
    }
}

/// The context a request acts in: as `did` (anonymous for `None`),
/// presenting `bearer` for it, and dispatched only before `expires_at`. Every
/// surface builds its caller's context here, so a caller gets the same
/// context over HTTP as through FFI.
pub fn request_context(
    did: Option<&Did>,
    bearer: Option<&str>,
    expires_at: Option<u64>,
) -> RequestContext {
    acting_as(RequestContext::default(), did, bearer, expires_at)
}

/// `base` acting as `did`, as [`request_context`] builds it: its identity,
/// bearer and expiry are replaced, cleared for an anonymous `did`, and every
/// other restriction it carries is kept.
pub(super) fn acting_as(
    base: RequestContext,
    did: Option<&Did>,
    bearer: Option<&str>,
    expires_at: Option<u64>,
) -> RequestContext {
    let did = did.map(ToString::to_string);
    let bearer = did.as_ref().and(bearer).map(str::to_owned);
    base.with_identity(did.clone())
        .with_bearer(did, bearer)
        .with_authorization_expiration(expires_at)
}

/// The `exp` `token` claims, read without checking the token: for a token a
/// trusted host hands over, which the party it is presented to checks.
pub fn unverified_expiry(token: &str) -> Option<u64> {
    super::verify::claims_of(token)?.get("exp")?.as_u64()
}
