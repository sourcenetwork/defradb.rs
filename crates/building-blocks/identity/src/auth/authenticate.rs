use defra_core::RequestContext;

use super::verify::check_bearer;
use super::{Caller, Rejection};

/// Who a request acts as, and the context it acts in.
#[derive(Debug, Clone, Default)]
pub struct Authenticated {
    /// `None` for an anonymous request.
    pub caller: Option<Caller>,
    pub context: RequestContext,
}

impl Authenticated {
    /// `base`, a context the request already carries, acting as this
    /// caller: its identity, bearer and expiry are this one's (cleared for
    /// an anonymous request), and every other restriction it set is kept.
    pub fn onto(self, base: RequestContext) -> RequestContext {
        let Some(caller) = self.caller else {
            return super::caller::acting_as(base, None, None, None);
        };
        let bearer = self.context.bearer_token_for(caller.did.as_str());
        super::caller::acting_as(
            base,
            Some(&caller.did),
            bearer.as_deref(),
            Some(caller.expires_at),
        )
    }
}

/// The token an `Authorization` header carries: `None` for no header, or a
/// `Bearer` (or `bearer`) scheme with nothing after it. Any other scheme is
/// an invalid token.
pub fn bearer_of(header: Option<&str>) -> crate::Result<Option<&str>> {
    Ok(token_of(header)?)
}

fn token_of(header: Option<&str>) -> Result<Option<&str>, Rejection> {
    let Some(header) = header else {
        return Ok(None);
    };
    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .ok_or(Rejection::InvalidToken)?
        .trim();
    Ok((!token.is_empty()).then_some(token))
}

/// Authenticates a request by its `Authorization` header against the
/// audiences the serving surface answers to. Without a token the request is
/// anonymous: it acts as no one, never as the node or an identity the node
/// was configured with. A token is checked by
/// [`verify_bearer`](super::verify_bearer).
pub fn authenticate(header: Option<&str>, audiences: &[&str]) -> Result<Authenticated, Rejection> {
    let Some(token) = token_of(header)? else {
        return Ok(Authenticated {
            caller: None,
            context: super::request_context(None, None, None),
        });
    };
    let caller = check_bearer(token, audiences)?;
    Ok(Authenticated {
        context: caller.context(token),
        caller: Some(caller),
    })
}
