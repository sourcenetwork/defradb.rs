//! SSE endpoint for streaming event bus events.

use std::convert::Infallible;

use axum::{
    extract::{Query, State},
    response::sse::{Event, Sse},
};
use db::stream::delivery::{self, events, DocumentVisibility};
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::delivery::{sse, FixedEventVisibility, LookupCollections, SubscribedQueries};
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::{check_node_access, resolve_signing_config};
use crate::router::AppState;
use crate::router::NodePermission;

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub event: Option<String>,
}

/// GET /api/v0/events — stream event bus events as SSE.
///
/// Optional query param `?event=topic-peer-event` filters by event name. The
/// stream ends with its `complete` event once the server's edge stops
/// admitting requests.
pub async fn events_sse(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<EventsQuery>,
) -> crate::Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>> {
    let filter = delivery::event_filter(params.event.as_deref())
        .map_err(|error| HttpError::BadRequest(error.to_string()))?;
    for permission in filter.permissions {
        check_node_access(&state, &identity, *permission).await?;
    }
    let can_read_replicators =
        check_node_access(&state, &identity, NodePermission::P2pReplicatorList)
            .await
            .is_ok();

    let event_bus = state
        .event_bus
        .as_ref()
        .ok_or_else(|| HttpError::ServiceUnavailable("event bus is not available".to_string()))?;

    let subscription = event_bus.subscribe(&filter.events);
    let did = identity.did().cloned();
    let acting_did = did.as_ref().map(|d| d.as_str().to_string());
    let context = defra_core::RequestContext::default().with_bearer(
        identity.did().map(ToString::to_string),
        identity
            .did()
            .and_then(|did| identity.context().bearer_token_for(did.as_str())),
    );
    let collections = state.collection_lookup.clone().map(LookupCollections);
    let acp_enabled = state.document_acp().is_some();
    let visibility = DocumentVisibility::new(
        SubscribedQueries {
            signing_config: resolve_signing_config(&state, &identity),
            acting_did,
            state: state.clone(),
            identity,
        },
        collections,
        did,
        context,
        acp_enabled,
    );

    Ok(sse(events(
        subscription,
        state.edge.closing(),
        FixedEventVisibility {
            documents: visibility,
            replicators_visible: can_read_replicators,
        },
    )))
}
