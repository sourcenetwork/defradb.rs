//! Global auth middleware: authentication only.
//!
//! Intercepts every matched request and parses the identity from the
//! Authorization header. It decides no node permission: every node access
//! check runs in the core operation the handler calls, the same decision
//! every other surface gets (#3716).
//!
//! It also builds the request's [`RequestContext`] with the parsed identity
//! acting in it and stores it in the request's extensions, where the handlers
//! take it (see [`crate::request_scope`]) so DB-layer NAC checks resolve who
//! is acting, reusing the single parse done here rather than a separate
//! middleware that re-verified the JWT.

use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};

use defra_core::RequestContext;
use identity::auth::Authenticated;

use crate::identity_extractor::{authenticate_headers, MiddlewareIdentity};
use crate::route_permissions::{route_permission, RoutePermission};
use crate::router::AppState;

/// The header a client names itself by: its writes' update events carry the
/// tag, and a subscription that sends it skips those events. Go has no such
/// header and ignores it.
pub const ORIGIN_HEADER_NAME: &str = "x-defradb-origin";

/// The origin `headers` name ([`ORIGIN_HEADER_NAME`]); an empty or non-ASCII
/// value names none.
pub(crate) fn origin_from_headers(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(ORIGIN_HEADER_NAME)
        .and_then(|value| value.to_str().ok())
        .filter(|origin| !origin.is_empty())
        .map(str::to_owned)
}

/// Auth middleware that authenticates the caller of every non-exempt route.
///
/// Applied via `Router::route_layer()` so it runs after routing
/// (MatchedPath is available) but before the handler.
pub async fn auth_middleware(
    State(state): State<AppState>,
    matched_path: Option<MatchedPath>,
    mut request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = matched_path
        .as_ref()
        .map(|mp| mp.as_str())
        .unwrap_or_else(|| {
            tracing::warn!("MatchedPath unavailable in auth middleware — allowing request");
            ""
        });

    let permission = route_permission(path, &method);
    let is_exempt = matches!(permission, RoutePermission::Exempt);

    // Authenticate the caller once. The same value is reused below both to
    // pre-populate the handler extension and to bind the request-scoped NAC
    // context, so the JWT is verified only once per request.
    let authenticated = match permission {
        RoutePermission::Exempt => Authenticated::default(),
        _ => {
            match authenticate_headers(
                request.headers(),
                &state.origin_audiences,
                state.document_acp(),
            ) {
                Ok(authenticated) => authenticated,
                Err(err) => return err.into_response(),
            }
        }
    };

    let (_, context) = bind_caller(&mut request, authenticated, !is_exempt);
    context.mirror(next.run(request)).await
}

fn bind_caller(
    request: &mut Request,
    authenticated: Authenticated,
    publish_identity: bool,
) -> (Option<identity::Did>, RequestContext) {
    let acting_did = authenticated.caller.map(|caller| caller.did);
    if publish_identity {
        request
            .extensions_mut()
            .insert(MiddlewareIdentity(acting_did.clone()));
    }
    // The verified caller's context, named by the client's origin header.
    let context = authenticated
        .context
        .with_origin(origin_from_headers(request.headers()));
    request.extensions_mut().insert(context.clone());
    (acting_did, context)
}

/// Authenticate application routes with this node's credential verifier.
/// The application owner decides operation permissions; a verified caller is
/// never itself a document or node-access grant.
pub async fn authenticate_application(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let authenticated = match authenticate_headers(
        request.headers(),
        &state.origin_audiences,
        state.document_acp(),
    ) {
        Ok(authenticated) => authenticated,
        Err(error) => return error.into_response(),
    };
    let (_, context) = bind_caller(&mut request, authenticated, true);
    context.mirror(next.run(request)).await
}
