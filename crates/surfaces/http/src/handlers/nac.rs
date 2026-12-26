//! NAC (Node Access Control) handlers: each reads the request and runs the
//! operation both the HTTP and the P2P API serve, from `db::client::serve`.
//! `enable` and the batch relationship route are Rust only.

use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use db::client::serve;
use db::client::wire::{
    ActorRelationshipAddedAnswer, ActorRelationshipDeletedAnswer, CollectionRelationshipBody,
    NodeAcpStatusAnswer, NodeRelationshipBody, SourcePermissionAnswer,
};

use super::txn_header::call_context;
use crate::error::{http_error_from_operation, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// `POST /api/v0/acp/node/source-permission`: staged in the caller's
/// transaction.
pub async fn change_source_permission(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<query::txn::SourcePermission>,
) -> crate::Result<Json<SourcePermissionAnswer>> {
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::change_source_permission(state.executor.as_ref(), &context, &body).await?,
    ))
}

/// Request body for enabling NAC (Go-compatible format).
#[derive(Debug, serde::Deserialize)]
pub struct EnableNacRequest {
    /// The owner DID to initialize NAC with.
    #[serde(rename = "OwnerDID")]
    pub owner_did: String,
}

/// `POST /api/v0/acp/node/enable`: sets NAC up, its owner the caller.
pub async fn enable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<EnableNacRequest>,
) -> crate::Result<StatusCode> {
    let nac = state.require_nac()?;
    let owner = serve::node_acp_owner(&identity.context(), &body.owner_did)?;
    nac.enable(&owner).await.map_err(|e| {
        tracing::warn!(error = %e, "NAC enable operation failed");
        http_error_from_operation(e)
    })?;
    Ok(StatusCode::OK)
}

/// `GET /api/v0/acp/node/status`. Go's `acpHandler.GetNACStatus`.
pub async fn get_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<NodeAcpStatusAnswer>> {
    Ok(Json(
        serve::node_acp_status(state.executor.as_ref(), &identity.context()).await?,
    ))
}

/// Query for GET /api/v0/acp/node/explain.
#[derive(Debug, serde::Deserialize)]
pub struct ExplainQuery {
    pub subject: String,
}

/// `GET /api/v0/acp/node/explain?subject=<did>`
pub async fn explain_subject(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(query): Query<ExplainQuery>,
) -> crate::Result<Json<Vec<acp::nac::PermissionProvenance>>> {
    let executor = state.executor.as_ref();
    Ok(Json(
        serve::explain_node_acp(executor, &identity.context(), &query.subject).await?,
    ))
}

/// `POST /api/v0/acp/node/relationship`. Go's
/// `acpHandler.AddNACActorRelationship`.
pub async fn go_add_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<NodeRelationshipBody>,
) -> crate::Result<Json<ActorRelationshipAddedAnswer>> {
    let executor = state.executor.as_ref();
    Ok(Json(
        serve::add_node_relationship(executor, &identity.context(), &body).await?,
    ))
}

/// `POST /api/v0/acp/node/relationships`: several at once, in order.
pub async fn go_add_relationships(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(bodies): Json<Vec<NodeRelationshipBody>>,
) -> crate::Result<Json<Vec<ActorRelationshipAddedAnswer>>> {
    let executor = state.executor.as_ref();
    Ok(Json(
        serve::add_node_relationships(executor, &identity.context(), &bodies).await?,
    ))
}

/// `DELETE /api/v0/acp/node/relationship`. Go's
/// `acpHandler.DeleteNACActorRelationship`.
pub async fn go_remove_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<NodeRelationshipBody>,
) -> crate::Result<Json<ActorRelationshipDeletedAnswer>> {
    let executor = state.executor.as_ref();
    Ok(Json(
        serve::delete_node_relationship(executor, &identity.context(), &body).await?,
    ))
}

/// Parse a required JSON object body without axum's `Json` extractor, so bodies
/// sent without `Content-Type: application/json` are still decoded and
/// malformed or non-object JSON (including `[]`, which derived `Deserialize`
/// with `#[serde(default)]` would otherwise accept as a sequence) answers 400
/// (Go's status) rather than 415 or 422.
fn required_object_body<T>(body: &Bytes) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| HttpError::BadRequest(format!("invalid request body: {e}")))?;
    if !value.is_object() {
        return Err(HttpError::BadRequest(
            "invalid request body: expected JSON object".to_string(),
        ));
    }
    serde_json::from_value(value)
        .map_err(|e| HttpError::BadRequest(format!("invalid request body: {e}")))
}

/// `POST /api/v0/acp/collection/relationship`
pub async fn add_collection_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Bytes,
) -> crate::Result<Json<ActorRelationshipAddedAnswer>> {
    let body: CollectionRelationshipBody = required_object_body(&body)?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::add_collection_relationship(state.executor.as_ref(), &context, &body).await?,
    ))
}

/// `DELETE /api/v0/acp/collection/relationship`
pub async fn remove_collection_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Bytes,
) -> crate::Result<Json<ActorRelationshipDeletedAnswer>> {
    let body: CollectionRelationshipBody = required_object_body(&body)?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::delete_collection_relationship(state.executor.as_ref(), &context, &body).await?,
    ))
}

/// `POST /api/v0/acp/node/disable`. Go's `acpHandler.DisableNAC`.
pub async fn disable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<()>> {
    serve::disable_node_acp(state.executor.as_ref(), &identity.context()).await?;
    Ok(Json(()))
}

/// `POST /api/v0/acp/node/re-enable`. Go's `acpHandler.ReEnableNAC`.
pub async fn re_enable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<()>> {
    serve::re_enable_node_acp(state.executor.as_ref(), &identity.context()).await?;
    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockQueryExecutor;
    use crate::router::AppStateBuilder;
    use query::executor::QueryExecutor;
    use std::sync::Arc;

    fn relationship(relation: &str, target_actor: &str) -> NodeRelationshipBody {
        NodeRelationshipBody {
            relation: relation.into(),
            target_actor: target_actor.into(),
        }
    }

    #[nuclei::test]
    async fn add_relationships_prevalidates_and_returns_ordered_results() {
        let requestor = identity::Did::new("did:key:requestor").unwrap();
        let target = identity::Did::new("did:key:target").unwrap();
        let executor = Arc::new(MockQueryExecutor::new());
        let state = AppStateBuilder::new(
            Arc::clone(&executor) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .build();
        let identity = ExtractIdentity::from_did(Some(requestor));

        let result = go_add_relationships(
            State(state.clone()),
            identity.clone(),
            Json(vec![
                relationship("admin", target.as_str()),
                relationship("owner", "did:key:other"),
            ]),
        )
        .await;

        assert!(matches!(result, Err(HttpError::BadRequest(_))));
        assert!(executor.nac_relationships().is_empty());

        let Json(results) = go_add_relationships(
            State(state),
            identity,
            Json(vec![
                relationship("admin", target.as_str()),
                relationship("admin", target.as_str()),
            ]),
        )
        .await
        .unwrap();

        assert_eq!(
            results
                .iter()
                .map(|result| result.existed_already)
                .collect::<Vec<_>>(),
            vec![false, true]
        );
    }

    /// An empty target in a batch is refused with Go's empty-target error
    /// before anything is written, even with no identity acting: the batch
    /// checks its entries first.
    #[nuclei::test]
    async fn add_relationships_refuses_an_empty_target_before_writing() {
        let target = identity::Did::new("did:key:target").unwrap();
        let executor = Arc::new(MockQueryExecutor::new());
        let state = AppStateBuilder::new(
            Arc::clone(&executor) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .build();

        let result = go_add_relationships(
            State(state),
            ExtractIdentity::from_did(None),
            Json(vec![
                relationship("admin", target.as_str()),
                relationship("admin", ""),
            ]),
        )
        .await;

        match result {
            Err(HttpError::BadRequest(message)) => {
                assert_eq!(message, "acp relationship target actor must not be empty")
            }
            other => panic!("expected a bad request, got {:?}", other.map(|_| ())),
        }
        assert!(
            executor.nac_relationships().is_empty(),
            "nothing is written"
        );
    }

    #[nuclei::test]
    async fn collection_relationship_handlers_wire_pascal_case_body_and_results() {
        let requestor = identity::Did::new("did:key:requestor").unwrap();
        let target = identity::Did::new("did:key:target").unwrap();
        let executor = Arc::new(MockQueryExecutor::new());
        let state = AppStateBuilder::new(
            Arc::clone(&executor) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .build();
        let identity = ExtractIdentity::from_did(Some(requestor));
        let payload = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "Collection": "Notes",
                "Relation": "reader",
                "TargetActor": target.as_str(),
            }))
            .unwrap(),
        );

        let Json(first) = add_collection_relationship(
            State(state.clone()),
            identity.clone(),
            HeaderMap::new(),
            payload.clone(),
        )
        .await
        .unwrap();
        assert!(!first.existed_already);
        assert_eq!(
            executor.nac_collection_relationships(),
            vec![("Notes".into(), "reader".into(), target.to_string())]
        );

        let Json(second) = add_collection_relationship(
            State(state.clone()),
            identity.clone(),
            HeaderMap::new(),
            payload.clone(),
        )
        .await
        .unwrap();
        assert!(second.existed_already);

        let Json(removed) = remove_collection_relationship(
            State(state.clone()),
            identity.clone(),
            HeaderMap::new(),
            payload.clone(),
        )
        .await
        .unwrap();
        assert!(removed.record_found);
        assert!(executor.nac_collection_relationships().is_empty());

        let Json(missing) =
            remove_collection_relationship(State(state), identity, HeaderMap::new(), payload)
                .await
                .unwrap();
        assert!(!missing.record_found);

        // Omitted JSON fields default to empty strings so the core enforces
        // the documented refusal order instead of rejecting early.
        let omitted: CollectionRelationshipBody =
            serde_json::from_value(serde_json::json!({})).expect("omitted fields default to empty");
        assert_eq!(omitted.collection, "");
        assert_eq!(omitted.relation, "");
        assert_eq!(omitted.target_actor, "");
    }

    #[nuclei::test]
    async fn collection_relationship_routes_decode_without_content_type_and_return_400_on_bad_json()
    {
        use axum::body::Body;
        use axum::http::{Method, Request, StatusCode};
        use tower::ServiceExt;

        let executor = Arc::new(MockQueryExecutor::new());
        let state = AppStateBuilder::new(
            Arc::clone(&executor) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .build();
        let router = crate::router::create_router_with_state(state);

        let valid_body =
            r#"{"Collection":"Notes","Relation":"reader","TargetActor":"did:key:target"}"#;

        // Valid JSON sent without `Content-Type: application/json` (e.g. raw
        // `curl -d`) is accepted rather than rejected with 415.
        for method in [Method::POST, Method::DELETE] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method.clone())
                        .uri("/api/v0/acp/collection/relationship")
                        .body(Body::from(valid_body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{method} without content-type should decode valid JSON"
            );
        }

        // Malformed, empty, non-object, or wrong-typed bodies answer 400 (never
        // axum `Json`'s 415 or 422), with or without `Content-Type`.
        for method in [Method::POST, Method::DELETE] {
            for (content_type, body) in [
                (None, ""),
                (None, "{not json"),
                (None, "[]"),
                (Some("application/json"), "{not json"),
                (Some("application/json"), "[]"),
                (Some("application/json"), r#"{"Collection":5}"#),
            ] {
                let mut builder = Request::builder()
                    .method(method.clone())
                    .uri("/api/v0/acp/collection/relationship");
                if let Some(ct) = content_type {
                    builder = builder.header("content-type", ct);
                }
                let response = router
                    .clone()
                    .oneshot(builder.body(Body::from(body)).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{method} content_type={content_type:?} body={body:?}"
                );
            }
        }
    }

    #[nuclei::test]
    async fn collection_relationship_routes_forward_and_validate_txn_header() {
        use axum::body::Body;
        use axum::http::{Method, Request, StatusCode};
        use tower::ServiceExt;

        let executor = Arc::new(MockQueryExecutor::new());
        let state = AppStateBuilder::new(
            Arc::clone(&executor) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .build();
        let router = crate::router::create_router_with_state(state);

        let valid_body =
            r#"{"Collection":"Notes","Relation":"reader","TargetActor":"did:key:target"}"#;

        for (method, txn) in [(Method::POST, "42"), (Method::DELETE, "42")] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method.clone())
                        .uri("/api/v0/acp/collection/relationship")
                        .header("content-type", "application/json")
                        .header("x-defradb-tx", txn)
                        .body(Body::from(valid_body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{method} with valid tx");
        }
        assert_eq!(
            executor.nac_collection_txns(),
            vec![Some("42".to_string()), Some("42".to_string())]
        );

        let bad_tx = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v0/acp/collection/relationship")
                    .header("content-type", "application/json")
                    .header("x-defradb-tx", "not-a-number")
                    .body(Body::from(valid_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_tx.status(), StatusCode::BAD_REQUEST);
    }
}
