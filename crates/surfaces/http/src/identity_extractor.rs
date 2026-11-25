//! Identity extraction from HTTP Authorization headers.
//!
//! This module provides an Axum extractor for parsing JWT bearer tokens
//! from the Authorization header and extracting the identity.
//!
//! Token verification follows Go DefraDB behavior:
//! - Tokens are verified using the request Host header as the expected audience
//! - Token expiration and not-before claims are validated
//! - Invalid or expired tokens return 403 Forbidden

use axum::{
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, header::HOST, request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

use defra_core::RequestContext;
use identity::{from_token, verify_auth_token, Did, Identity, TokenIdentity};

use crate::error::ErrorResponse;

/// Extractor for identity from Authorization header.
///
/// Parses `Authorization: Bearer <JWT>` header and extracts the identity.
/// If no Authorization header is present, the identity is None (anonymous).
/// If the token is invalid or malformed, returns a 403 Forbidden error
/// (matching Go DefraDB behavior).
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

/// Error type for identity extraction failures.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum IdentityExtractionError {
    #[error("Token verification failed: {0}")]
    Delegation(#[source] crate::HttpError),
    /// Invalid token format or signature.
    /// Returns 403 Forbidden to match Go DefraDB behavior.
    #[error("Invalid token: {0}")]
    InvalidToken(String),
    /// Token verification failed (expired, not yet valid, or audience mismatch).
    /// Returns 403 Forbidden to match Go DefraDB behavior.
    #[error("Token verification failed: {0}")]
    TokenVerificationFailed(String),
    /// Missing or invalid Host header for authenticated request.
    /// Returns 403 Forbidden because audience verification cannot proceed.
    #[error("Host header error: {0}")]
    MissingHost(String),
}

/// Result of extracting and validating the Host header.
#[derive(Debug)]
enum HostHeaderResult {
    /// Valid Host header value (lowercased).
    Valid(String),
    /// Host header is missing.
    Missing,
    /// Host header contains invalid (non-ASCII) characters.
    Invalid,
}

/// Extract and validate the Host header from HTTP headers.
fn extract_host_header(headers: &axum::http::HeaderMap) -> HostHeaderResult {
    match headers.get(HOST) {
        Some(value) => match value.to_str() {
            Ok(s) if !s.is_empty() => HostHeaderResult::Valid(s.to_lowercase()),
            Ok(_) => {
                tracing::warn!("Empty Host header in request");
                HostHeaderResult::Missing
            }
            Err(_) => {
                tracing::warn!("Host header contains non-ASCII characters");
                HostHeaderResult::Invalid
            }
        },
        None => {
            tracing::warn!("Missing Host header in request");
            HostHeaderResult::Missing
        }
    }
}

/// Identity pre-populated by the auth middleware.
///
/// When present in request extensions, `ExtractIdentity` reuses this
/// instead of re-parsing the Authorization header.
#[derive(Clone, Debug)]
pub(crate) struct MiddlewareIdentity(pub Option<Did>);

/// The caller a request's headers authenticate, for a node whose document
/// ACP may take a caller's own delegation as its credential.
///
/// A delegation names the node's worker and deployment and is verified by
/// the ACP that will act under it, so it needs no `Host` audience. Any other
/// bearer is an identity token, checked as [`parse_identity_from_headers`]
/// checks it.
pub(crate) fn caller_from_headers(
    headers: &axum::http::HeaderMap,
    delegations: Option<&dyn crate::router::DocumentAcpOperations>,
) -> Result<Option<acp::AuthenticatedCaller>, IdentityExtractionError> {
    let delegated = delegations.and_then(|acp| {
        let token = headers.get(AUTHORIZATION)?.to_str().ok()?;
        let token = token
            .strip_prefix("Bearer ")
            .or_else(|| token.strip_prefix("bearer "))?
            .trim();
        acp.caller_of_delegation(token)
    });
    match delegated {
        Some(Ok(caller)) => Ok(Some(caller)),
        Some(Err(error)) => Err(IdentityExtractionError::Delegation(error)),
        None => parse_identity_from_headers(headers),
    }
}

/// Parse identity from HTTP headers (shared between middleware and extractors).
///
/// Extracts the Authorization header, validates the Host header for
/// authenticated requests, and returns the verified caller and expiration.
pub(crate) fn parse_identity_from_headers(
    headers: &axum::http::HeaderMap,
) -> Result<Option<acp::AuthenticatedCaller>, IdentityExtractionError> {
    let auth_value = match headers.get(AUTHORIZATION) {
        Some(value) => match value.to_str() {
            Ok(s) => Some(s.to_string()),
            Err(_) => {
                return Err(IdentityExtractionError::InvalidToken(
                    "Authorization header contains invalid characters".to_string(),
                ))
            }
        },
        None => None,
    };

    let has_auth_token = match &auth_value {
        Some(auth) => {
            let trimmed = auth
                .strip_prefix("Bearer ")
                .or_else(|| auth.strip_prefix("bearer "));
            trimmed.map(|t| !t.trim().is_empty()).unwrap_or(false)
        }
        _ => false,
    };

    let host_result = extract_host_header(headers);

    let host = match host_result {
        HostHeaderResult::Valid(h) => h,
        HostHeaderResult::Missing if has_auth_token => {
            return Err(IdentityExtractionError::MissingHost(
                "Host header required for authenticated requests".to_string(),
            ));
        }
        HostHeaderResult::Invalid if has_auth_token => {
            return Err(IdentityExtractionError::MissingHost(
                "valid Host header required for authenticated requests".to_string(),
            ));
        }
        _ => String::new(),
    };

    extract_identity_from_auth_header(auth_value.as_deref(), &host)
}

impl IntoResponse for IdentityExtractionError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            IdentityExtractionError::Delegation(source) => (
                StatusCode::FORBIDDEN,
                format!("Token verification failed: {source}"),
            ),
            // Go DefraDB returns 403 Forbidden for invalid tokens, not 401 Unauthorized
            IdentityExtractionError::InvalidToken(msg) => {
                (StatusCode::FORBIDDEN, format!("Invalid token: {}", msg))
            }
            // Token verification failures (expired, audience mismatch) also return 403
            IdentityExtractionError::TokenVerificationFailed(msg) => (
                StatusCode::FORBIDDEN,
                format!("Token verification failed: {}", msg),
            ),
            // Missing/invalid Host header for authenticated request returns 403
            IdentityExtractionError::MissingHost(msg) => {
                (StatusCode::FORBIDDEN, format!("Host header error: {}", msg))
            }
        };

        (
            status,
            Json(ErrorResponse {
                error: message,
                code: None,
                outcome: None,
            }),
        )
            .into_response()
    }
}

/// Extract identity from Authorization header value.
///
/// Behavior matches Go DefraDB:
/// - No Authorization header → anonymous
/// - "Bearer " with empty token → anonymous
/// - `"Bearer <token>"` → parse and verify token, 403 on failure
/// - Non-Bearer auth → 403 Forbidden (treated as invalid token)
///
/// Token verification includes:
/// - Expiration check (exp claim)
/// - Not-before check (nbf claim)
/// - Audience check (aud claim must contain expected_audience)
fn extract_identity_from_auth_header(
    auth_value: Option<&str>,
    expected_audience: &str,
) -> Result<Option<acp::AuthenticatedCaller>, IdentityExtractionError> {
    let Some(auth_value) = auth_value else {
        // No Authorization header = anonymous request
        return Ok(None);
    };

    // Check for Bearer prefix (case-insensitive for "Bearer" only)
    let token = if let Some(token) = auth_value.strip_prefix("Bearer ") {
        token.trim()
    } else if let Some(token) = auth_value.strip_prefix("bearer ") {
        token.trim()
    } else {
        // Go DefraDB behavior: Non-Bearer auth is treated as an invalid token.
        // strings.TrimPrefix doesn't strip if prefix doesn't match, so the
        // whole header becomes the "token" and fails to parse → 403 Forbidden.
        return Err(IdentityExtractionError::InvalidToken(
            "unsupported authorization scheme (expected Bearer)".to_string(),
        ));
    };

    // Empty token after stripping prefix = anonymous
    if token.is_empty() {
        return Ok(None);
    }

    // Parse the token (validates signature)
    let token_identity = from_token(token.as_bytes())
        .map_err(|e| IdentityExtractionError::InvalidToken(e.to_string()))?;

    // Verify token (expiration, not-before, audience)
    // Go DefraDB uses req.Host as expected audience
    verify_auth_token(&token_identity, expected_audience)
        .map_err(|e| IdentityExtractionError::TokenVerificationFailed(e.to_string()))?;

    // Extract DID
    let did = token_identity
        .did()
        .map_err(|e| IdentityExtractionError::InvalidToken(e.to_string()))?;

    Ok(Some(acp::AuthenticatedCaller {
        did,
        expires_at: token_identity.claims.exp,
    }))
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

        // Fallback: parse from headers (for routes/tests without the middleware).
        let caller = parse_identity_from_headers(&parts.headers)?;
        let context = context
            .unwrap_or_else(|| {
                RequestContext::default()
                    .with_origin(crate::auth_middleware::origin_from_headers(&parts.headers))
            })
            .with_authorization_expiration(caller.as_ref().map(|caller| caller.expires_at));
        Ok(ExtractIdentity {
            did: caller.map(|caller| caller.did),
            context: Some(context),
        })
    }
}

/// Full token identity extractor.
///
/// Similar to `ExtractIdentity` but keeps the full `TokenIdentity`
/// for cases where more than just the DID is needed (e.g., audience verification).
#[derive(Debug)]
pub struct ExtractTokenIdentity(pub Option<TokenIdentity>);

impl ExtractTokenIdentity {
    /// Returns the extracted token identity if present.
    pub fn identity(&self) -> Option<&TokenIdentity> {
        self.0.as_ref()
    }

    /// Returns the DID if identity is present.
    ///
    /// If a token identity exists but DID derivation fails, logs a warning
    /// and returns None. For explicit error handling, use `try_did()`.
    pub fn did(&self) -> Option<Did> {
        self.0.as_ref().and_then(|id| match id.did() {
            Ok(did) => Some(did),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to derive DID from validated token identity - treating as anonymous"
                );
                None
            }
        })
    }

    /// Returns the DID if identity is present, or an error if DID derivation fails.
    ///
    /// Use this when you need to explicitly handle DID derivation errors.
    pub fn try_did(&self) -> crate::Result<Option<Did>> {
        self.try_did_identity().map_err(crate::HttpError::from)
    }

    fn try_did_identity(&self) -> Result<Option<Did>, IdentityExtractionError> {
        match &self.0 {
            Some(id) => {
                let did = id
                    .did()
                    .map_err(|e| IdentityExtractionError::InvalidToken(e.to_string()))?;
                Ok(Some(did))
            }
            None => Ok(None),
        }
    }
}

/// Extract full token identity from Authorization header value.
///
/// Same behavior as `extract_identity_from_auth_header` but returns
/// the full `TokenIdentity` instead of just the DID.
///
/// Token verification includes:
/// - Expiration check (exp claim)
/// - Not-before check (nbf claim)
/// - Audience check (aud claim must contain expected_audience)
fn extract_token_identity_from_auth_header(
    auth_value: Option<&str>,
    expected_audience: &str,
) -> Result<Option<TokenIdentity>, IdentityExtractionError> {
    let Some(auth_value) = auth_value else {
        return Ok(None);
    };

    // Check for Bearer prefix (case-insensitive for "Bearer" only)
    let token = if let Some(token) = auth_value.strip_prefix("Bearer ") {
        token.trim()
    } else if let Some(token) = auth_value.strip_prefix("bearer ") {
        token.trim()
    } else {
        // Go DefraDB behavior: Non-Bearer auth is treated as an invalid token → 403
        return Err(IdentityExtractionError::InvalidToken(
            "unsupported authorization scheme (expected Bearer)".to_string(),
        ));
    };

    if token.is_empty() {
        return Ok(None);
    }

    // Parse the token (validates signature)
    let token_identity = from_token(token.as_bytes())
        .map_err(|e| IdentityExtractionError::InvalidToken(e.to_string()))?;

    // Verify token (expiration, not-before, audience)
    verify_auth_token(&token_identity, expected_audience)
        .map_err(|e| IdentityExtractionError::TokenVerificationFailed(e.to_string()))?;

    Ok(Some(token_identity))
}

impl<S> FromRequestParts<S> for ExtractTokenIdentity
where
    S: Send + Sync,
{
    type Rejection = IdentityExtractionError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // Get the auth header value, returning error for malformed headers
        let auth_value: Option<String> = match parts.headers.get(AUTHORIZATION) {
            Some(value) => match value.to_str() {
                Ok(s) => Some(s.to_string()),
                Err(_) => {
                    return Err(IdentityExtractionError::InvalidToken(
                        "Authorization header contains invalid characters".to_string(),
                    ))
                }
            },
            None => None,
        };

        // Check if request has an Authorization header with a token
        let has_auth_token = auth_value
            .as_deref()
            .and_then(|auth| {
                auth.strip_prefix("Bearer ")
                    .or_else(|| auth.strip_prefix("bearer "))
            })
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false);

        // Get Host header for audience verification (matches Go DefraDB behavior)
        // For authenticated requests, require a valid Host header — this prevents
        // token bypass via missing/malformed Host header.
        let host = match extract_host_header(&parts.headers) {
            HostHeaderResult::Valid(h) => h,
            HostHeaderResult::Missing if has_auth_token => {
                return Err(IdentityExtractionError::MissingHost(
                    "Host header required for authenticated requests".to_string(),
                ));
            }
            HostHeaderResult::Invalid if has_auth_token => {
                return Err(IdentityExtractionError::MissingHost(
                    "valid Host header required for authenticated requests".to_string(),
                ));
            }
            // Anonymous requests don't need Host header
            _ => String::new(),
        };

        let result = extract_token_identity_from_auth_header(auth_value.as_deref(), &host)?;
        Ok(ExtractTokenIdentity(result))
    }
}
