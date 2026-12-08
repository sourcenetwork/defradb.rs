//! The caller of an HTTP request, as [`identity::auth::authenticate`] proves
//! it from the `Authorization` header. A token must name the request's `Host`
//! (lowercased) or the host of one of the node's allowed origins in its `aud`,
//! as Go checks it; a refused token answers 403 with Go's reason.

use axum::{
    extract::FromRequestParts,
    http::{
        header::{AUTHORIZATION, HOST},
        request::Parts,
        HeaderMap,
    },
    response::{IntoResponse, Response},
};

use defra_core::RequestContext;
use identity::auth::{authenticate, Authenticated, Caller, DelegationCheck, Rejection};
use identity::Did;

/// Extractor for identity from Authorization header.
///
/// Parses `Authorization: Bearer <JWT>` header and extracts the identity.
/// If no Authorization header is present, the identity is None (anonymous).
/// A refused token answers 403 Forbidden with its reason, as Go does.
///
/// The inner field is private to prevent construction without proper validation.
/// Use the extractor mechanism or `ExtractIdentity::anonymous()` for testing.
#[derive(Debug, Clone)]
pub struct ExtractIdentity {
    did: Option<Did>,
    /// The request's context, as the auth middleware built it.
    context: Option<RequestContext>,
}

impl ExtractIdentity {
    /// Create an anonymous identity (no authentication).
    /// Use this for testing or internal code that needs to represent anonymous access.
    pub fn anonymous() -> Self {
        Self::from_did(None)
    }

    /// Create an ExtractIdentity from an already-parsed DID.
    /// Used by the auth middleware to construct an ExtractIdentity for permission checks.
    pub(crate) fn from_did(did: Option<Did>) -> Self {
        Self { did, context: None }
    }

    /// Returns a reference to the extracted DID if present.
    pub fn did(&self) -> Option<&Did> {
        self.did.as_ref()
    }

    /// Consumes self and returns the extracted DID if present.
    pub fn into_did(self) -> Option<Did> {
        self.did
    }

    /// Check if this is an anonymous (unauthenticated) request.
    pub fn is_anonymous(&self) -> bool {
        self.did.is_none()
    }

    /// The context of the request this identity acts in: the one the auth
    /// middleware built, or [`RequestContext::ambient`] with this DID acting
    /// in it on a route served without the middleware.
    pub fn context(&self) -> RequestContext {
        if let Some(context) = &self.context {
            return context.clone();
        }
        let context = RequestContext::ambient();
        match &self.did {
            Some(did) => context.with_identity(Some(did.to_string())),
            None => context,
        }
    }
}

/// A request's credential was refused: answered 403 Forbidden with the
/// reason as its `error`.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum IdentityExtractionError {
    /// The node's document ACP refused a delegation, with its typed cause.
    #[error("Token verification failed: {0}")]
    Delegation(#[source] crate::HttpError),
    /// A bearer token refused, with Go's reason.
    #[error(transparent)]
    Rejected(#[from] Rejection),
}

impl IntoResponse for IdentityExtractionError {
    fn into_response(self) -> Response {
        crate::HttpError::from(self).into_response()
    }
}

/// Identity pre-populated by the auth middleware.
///
/// When present in request extensions, `ExtractIdentity` reuses this
/// instead of re-parsing the Authorization header.
#[derive(Clone, Debug)]
pub(crate) struct MiddlewareIdentity(pub Option<Did>);

/// The node's document ACP, as the delegation check [`authenticate`] runs:
/// a delegation it refuses keeps the ACP's typed cause.
struct DocumentAcpDelegations<'acp>(Option<&'acp dyn db::Client>);

impl DelegationCheck for DocumentAcpDelegations<'_> {
    type Error = IdentityExtractionError;

    fn caller_of_delegation(&self, token: &str) -> Option<Result<Caller, IdentityExtractionError>> {
        let delegated = self.0?.caller_of_delegation(token)?;
        Some(delegated.map_err(|error| IdentityExtractionError::Delegation(error.into())))
    }
}

/// Authenticates a request by its headers. The audiences are the request's
/// `Host`, lowercased, and `origins`, the hosts of the node's allowed
/// origins. A delegation the node's document ACP recognises (`delegations`)
/// is checked by it instead, against the worker and deployment it names.
pub(crate) fn authenticate_headers(
    headers: &HeaderMap,
    origins: &[String],
    delegations: Option<&dyn db::Client>,
) -> Result<Authenticated, IdentityExtractionError> {
    let header = headers
        .get(AUTHORIZATION)
        .map(|value| value.to_str().map_err(|_| Rejection::InvalidToken))
        .transpose()?;
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|host| !host.is_empty())
        .map(str::to_lowercase);
    let audiences: Vec<&str> = host
        .as_deref()
        .into_iter()
        .chain(origins.iter().map(String::as_str))
        .collect();
    authenticate(header, &audiences, &DocumentAcpDelegations(delegations))
}

/// The audience a token must name to be accepted by a node reached at
/// `url`, a URL or a bare `host:port` (an allowed origin, or the address a
/// client mints a token for): its host and port, lowercased, as Go's
/// `AuthAudienceForURL` gives it, without scheme, user, path, query or
/// fragment. `None` for one naming no host. Go takes the wildcard origin `*`
/// as the audience `*`, so a token minted for `*` passes every node allowing
/// any origin, and the opaque origin `null` (RFC 6454) as the audience
/// `null`; neither names a node here, so both are `None` too.
pub fn audience_for_url(url: &str) -> Option<String> {
    let authority = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = authority.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.to_lowercase();
    (!host.is_empty() && host != "*" && host != "null").then_some(host)
}

impl<S> FromRequestParts<S> for ExtractIdentity
where
    S: Send + Sync,
{
    type Rejection = IdentityExtractionError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // If the auth middleware already parsed identity, reuse it.
        let context = parts.extensions.get::<RequestContext>().cloned();
        if let Some(mid) = parts.extensions.get::<MiddlewareIdentity>() {
            return Ok(ExtractIdentity {
                did: mid.0.clone(),
                context,
            });
        }

        // A route served without the middleware checks against its Host,
        // and acts in the context the request already carries, if any, or
        // in one named by the client's origin header.
        let authenticated = authenticate_headers(&parts.headers, &[], None)?;
        let context = context.unwrap_or_else(|| {
            RequestContext::default()
                .with_origin(crate::auth_middleware::origin_from_headers(&parts.headers))
        });
        Ok(ExtractIdentity {
            did: authenticated
                .caller
                .as_ref()
                .map(|caller| caller.did.clone()),
            context: Some(authenticated.onto(context)),
        })
    }
}
