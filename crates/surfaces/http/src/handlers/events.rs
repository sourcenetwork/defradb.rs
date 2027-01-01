//! SSE endpoint for streaming event bus events.

use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    extract::{Query, State},
    response::sse::{Event, Sse},
};
use db::stream::delivery::{events, EventVisibility};
use defra_core::thread_bounds::MaybeBoxFuture;
use query::executor::QueryRequest;
use query::subscription::response_has_data;
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::delivery::sse;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::query_context::{
    execute_with_resolved_context, resolve_dac_bypass, resolve_signing_config,
};
use crate::router::AppState;
use crate::router::NodePermission;

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub event: Option<String>,
}

#[derive(Debug)]
struct EventSubscriptionFilter {
    permissions: &'static [NodePermission],
    events: Vec<events::EventName>,
}

const WILDCARD_EVENT_PERMISSIONS: &[NodePermission] = &[
    NodePermission::DocumentRead,
    NodePermission::P2pPeerInfo,
    NodePermission::DacStatus,
];

fn parse_event_filter(event: Option<&str>) -> crate::Result<EventSubscriptionFilter> {
    match event {
        None => Ok(EventSubscriptionFilter {
            permissions: WILDCARD_EVENT_PERMISSIONS,
            events: vec![events::EventName::WildCard],
        }),
        Some("topic-peer-event") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::P2pPeerInfo],
            events: vec![events::EventName::TopicPeerEvent],
        }),
        Some("acp-cache-invalidated") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![events::EventName::AcpCacheInvalidated],
        }),
        Some("acp-height-advanced") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![events::EventName::AcpHeightAdvanced],
        }),
        Some("acp-takeover-reconciled") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![events::EventName::AcpTakeoverReconciled],
        }),
        Some("update") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::DocumentRead],
            events: vec![events::EventName::Update],
        }),
        Some("merge-complete") => Ok(EventSubscriptionFilter {
            permissions: &[NodePermission::DocumentRead],
            events: vec![events::EventName::MergeComplete],
        }),
        Some(other) => Err(HttpError::BadRequest(format!(
            "unsupported event filter: {other}"
        ))),
    }
}

#[derive(Clone)]
struct EventAccessContext {
    executor: Arc<dyn query::executor::QueryExecutor>,
    collections: Option<Arc<dyn crate::router::CollectionLookup>>,
    signing_config: Option<defra_core::signing::SigningConfig>,
    state: AppState,
    identity: ExtractIdentity,
    did: Option<identity::Did>,
    acp_enabled: bool,
    /// The subscriber's bearer, which every per-event query presents.
    bearer: defra_core::RequestContext,
}

impl EventAccessContext {
    async fn can_observe_document_event(
        &self,
        collection_id: &str,
        doc_id: &str,
    ) -> crate::Result<bool> {
        let dac_bypass = resolve_dac_bypass(&self.state, &self.identity).await;
        let Some(collections) = &self.collections else {
            // Without collection metadata we cannot safely prove visibility.
            return Ok(!self.acp_enabled);
        };

        // The version lookup reads the store for a version the cache does not
        // hold: only when the ID is not a known collection's.
        let collection = match collections
            .find_collection_by_id(collection_id)
            .await
            .map_err(crate::error::internal_operation)?
        {
            Some(collection) => Some(collection),
            None => collections
                .get_collection_by_version_id(collection_id)
                .await
                .map_err(crate::error::internal_operation)?,
        };

        // An unknown collection could be a chunk one, which is gated even without ACP.
        let Some(collection) = collection else {
            return Ok(false);
        };

        // A chunk is gated by its parent even without ACP.
        let gated = if self.acp_enabled {
            collection.reads_are_gated()
        } else {
            collection.chunk_of.is_some()
        };
        if !gated {
            return Ok(true);
        }

        let subject_doc_id = if doc_id.is_empty() {
            None
        } else {
            Some(doc_id)
        };

        // A name that is not a GraphQL name is not read with: the probe is
        // written as query text.
        if !schema::is_name(&collection.name) {
            return Ok(false);
        }

        if let Some(subject_doc_id) = subject_doc_id {
            let query = format!(
                "query {{ {}(docID: {}) {{ _docID }} }}",
                collection.name,
                query::documents::quoted(subject_doc_id)
            );
            let response = execute_with_resolved_context(
                &self.state.edge,
                self.executor.clone(),
                QueryRequest::new(query)
                    .with_identity(self.did.clone())
                    .with_context(self.bearer.clone()),
                self.signing_config.clone(),
                dac_bypass,
                self.did.as_ref().map(|d| d.as_str().to_string()),
            )
            .await;

            return Ok(response_has_data(&response));
        }

        if !collection.is_branchable {
            return Ok(false);
        }

        let query = format!(r#"query {{ {}(limit: 1) {{ _docID }} }}"#, collection.name);
        let response = execute_with_resolved_context(
            &self.state.edge,
            self.executor.clone(),
            QueryRequest::new(query)
                .with_identity(self.did.clone())
                .with_context(self.bearer.clone()),
            self.signing_config.clone(),
            dac_bypass,
            self.did.as_ref().map(|d| d.as_str().to_string()),
        )
        .await;

        Ok(response_has_data(&response))
    }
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
    let filter = parse_event_filter(params.event.as_deref())?;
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
    let access = EventAccessContext {
        executor: state.executor.clone(),
        collections: state.collection_lookup.clone(),
        signing_config: resolve_signing_config(&state, &identity),
        state: state.clone(),
        identity: identity.clone(),
        did: identity.did().cloned(),
        acp_enabled: state.document_acp().is_some(),
        bearer: defra_core::RequestContext::default().with_bearer(
            identity.did().map(ToString::to_string),
            identity
                .did()
                .and_then(|did| identity.context().bearer_token_for(did.as_str())),
        ),
    };

    Ok(sse(events(
        subscription,
        state.edge.closing(),
        access,
        can_read_replicators,
    )))
}

impl EventVisibility for EventAccessContext {
    fn can_observe<'call>(
        &'call self,
        collection_id: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        Box::pin(async move {
            self.can_observe_document_event(collection_id, doc_id)
                .await
                .unwrap_or(false)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_event_filter_rejects_unknown_filters() {
        let err = parse_event_filter(Some("typo-event")).unwrap_err();
        assert!(matches!(err, HttpError::BadRequest(_)));
    }

    #[test]
    fn parse_event_filter_accepts_takeover_reports() {
        let filter = parse_event_filter(Some("acp-takeover-reconciled")).expect("takeover filter");
        assert_eq!(
            filter.events,
            vec![events::EventName::AcpTakeoverReconciled]
        );
        assert_eq!(filter.permissions, &[NodePermission::DacStatus]);
    }

    #[test]
    fn parse_event_filter_wildcard_requires_all_stream_permissions() {
        let filter = parse_event_filter(None).expect("wildcard filter");
        assert_eq!(filter.events, vec![events::EventName::WildCard]);
        assert_eq!(filter.permissions, WILDCARD_EVENT_PERMISSIONS);
    }
}
