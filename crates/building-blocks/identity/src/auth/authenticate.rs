use defra_core::RequestContext;

use super::verify::{check_bearer, check_bearer_signing_key_only};
use super::{Caller, Rejection};

/// Recognises a delegation, a credential a node's document ACP issues and
/// checks itself (a Vera delegation names the node's worker and deployment,
/// not a host). The surface that owns the document ACP owns the error too, so
/// a refused delegation keeps its typed cause.
pub trait DelegationCheck {
    /// What a refused request answers: a refused delegation, or a bearer
    /// token [`authenticate`] refused.
    type Error: From<Rejection>;

    /// The caller `token` delegates for, or why it is refused; `None` for a
    /// token that is no delegation.
    fn caller_of_delegation(&self, token: &str) -> Option<Result<Caller, Self::Error>>;
}

/// The [`DelegationCheck`] of a surface that takes no delegation.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDelegation;

impl DelegationCheck for NoDelegation {
    type Error = crate::Error;

    fn caller_of_delegation(&self, _token: &str) -> Option<crate::Result<Caller>> {
        None
    }
}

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
/// was configured with. A delegation `delegation` recognises acts as the
/// caller it names; any other token is checked by
/// [`verify_bearer`](super::verify_bearer).
pub fn authenticate<D>(
    header: Option<&str>,
    audiences: &[&str],
    delegation: &D,
) -> Result<Authenticated, D::Error>
where
    D: DelegationCheck,
{
    accept(token_of(header)?, audiences, false, delegation)
}

/// [`authenticate`] for a surface other than the HTTP API, which gets its
/// token bare: any token `delegation` does not recognise is checked by
/// [`verify_bearer_signing_key_only`](super::verify_bearer_signing_key_only).
pub fn authenticate_signing_key_only<D>(
    token: Option<&str>,
    audiences: &[&str],
    delegation: &D,
) -> Result<Authenticated, D::Error>
where
    D: DelegationCheck,
{
    accept(token, audiences, true, delegation)
}

fn accept<D>(
    token: Option<&str>,
    audiences: &[&str],
    signing_key_only: bool,
    delegation: &D,
) -> Result<Authenticated, D::Error>
where
    D: DelegationCheck,
{
    let Some(token) = token else {
        return Ok(Authenticated {
            caller: None,
            context: super::request_context(None, None, None),
        });
    };
    let caller = match delegation.caller_of_delegation(token) {
        Some(delegated) => delegated?,
        None if signing_key_only => check_bearer_signing_key_only(token, audiences)?,
        None => check_bearer(token, audiences)?,
    };
    Ok(Authenticated {
        context: caller.context(token),
        caller: Some(caller),
    })
}
