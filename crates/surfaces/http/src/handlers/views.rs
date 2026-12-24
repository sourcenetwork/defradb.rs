//! View endpoint handlers.

use axum::{body::Bytes, extract::State, http::HeaderMap, Json};

use crate::error::HttpError;
use crate::handlers::collection_selector::CollectionSelectorQuery;
use crate::handlers::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;
use schema::CollectionVersion;

/// Request body for adding a view (Go-compatible format).
#[derive(Debug, serde::Deserialize)]
pub struct AddViewRequest {
    #[serde(rename = "Query")]
    pub query: String,
    #[serde(rename = "SDL")]
    pub sdl: String,
    /// `Transform` is Rust's original name for Go's `TransformCID`.
    #[serde(rename = "TransformCID", alias = "Transform", default)]
    pub transform: Option<String>,
}

/// Request body for refreshing views (Go-compatible format).
#[derive(Debug, serde::Deserialize)]
pub struct ViewNamesRequest {
    #[serde(rename = "Names", default)]
    pub names: Option<Vec<String>>,
}

/// Add a view.
///
/// POST /api/v1/view
///
/// Creates a new Defra View from a GQL query and SDL schema.
///
/// Requires `ViewAdd` permission when NAC is enabled.
pub async fn add_view(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Bytes,
) -> crate::Result<Json<Vec<CollectionVersion>>> {
    let body: AddViewRequest = required_body(&body)?;

    let client = state.require_view()?;
    let context = call_context(&identity, &headers)?;

    let result = client
        .add_view(&context, &body.query, &body.sdl, body.transform.as_deref())
        .await?;

    Ok(Json(result))
}

/// The view listing's selector: `?name=<name>` lists one view.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ViewListQuery {
    pub name: Option<String>,
}

/// List every view with an active version, with its build action and status
/// (`defra.view.status.listing`).
///
/// GET /api/v0/view
///
/// A `name` with no active view fails with 404. Requires `list-view`
/// permission when NAC is enabled.
pub async fn list_views(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<ViewListQuery>,
) -> crate::Result<Json<Vec<db::ViewListing>>> {
    let client = state.require_view()?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        client.list_views(&context, query.name.as_deref()).await?,
    ))
}

/// Parse a required JSON body.
///
/// Not `Json`, which answers 422 where Go answers 400 for the same body
/// (`http/handler_store.go:236`), and which discards a body sent without a JSON
/// content type.
fn required_body<T>(body: &Bytes) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_slice(body)
        .map_err(|e| HttpError::BadRequest(format!("invalid request body: {e}")))
}

/// Read an optional `Names` body, absent when empty.
///
/// Dropping a caller's selection here silently widens the work from one view to
/// every view, so a body that is present but unparseable is refused.
fn view_names_from_body(body: &Bytes) -> crate::Result<Option<Vec<String>>> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    Ok(required_body::<ViewNamesRequest>(body)?.names)
}

/// Refresh materialized view caches.
///
/// POST /api/v1/view/refresh
///
/// Go's client sends no body and selects with query parameters, so the body is
/// optional here. Its `Names` and the query's `name` are both "restrict to
/// these views" and are unioned; neither one refreshes everything.
pub async fn refresh_views(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    query: CollectionSelectorQuery,
    body: Bytes,
) -> crate::Result<Json<serde_json::Value>> {
    let client = state.require_view()?;
    let context = call_context(&identity, &headers)?;

    client
        .refresh_views(
            &context,
            query.into_selector_with(view_names_from_body(&body)?),
        )
        .await?;

    Ok(Json(serde_json::json!({})))
}

/// Run explicit downsample history GC.
///
/// POST /api/v0/views/gc
///
/// Applies retention-based history cleanup for all or specific downsample views.
pub async fn gc_downsample_histories(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    body: Bytes,
) -> crate::Result<Json<serde_json::Value>> {
    let names = view_names_from_body(&body)?;

    state
        .require_view()?
        .gc_downsample_histories(&identity.context(), names)
        .await?;

    Ok(Json(serde_json::json!({})))
}
