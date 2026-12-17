//! NAC (Node Access Control) handlers.
//!
//! Go's routes read the request and call the core, which checks the caller's
//! node permissions and owns every error: status, disable, re-enable, and the
//! actor relationships. `enable` and the batch relationship route are Rust
//! only.

use axum::{body::Bytes, extract::State, http::HeaderMap, response::IntoResponse, Json};

use crate::error::{http_error_from_operation, HttpError};
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Request body for Go-compatible NAC relationship operations.
/// Go DefraDB uses: `{"Relation": "admin", "TargetActor": "did:key:..."}`
#[derive(Debug, serde::Deserialize)]
pub struct GoNacRelationshipRequest {
    /// Relation type (e.g., "admin").
    #[serde(rename = "Relation")]
    pub relation: String,
    /// Target actor DID.
    #[serde(rename = "TargetActor")]
    pub target_actor: String,
}

/// Request body for collection-level NAC relationship operations.
/// Uses PascalCase like [`GoNacRelationshipRequest`]:
/// `{"Collection": "<name>", "Relation": "reader", "TargetActor": "<did>"}`.
/// Omitted fields default to empty strings (matching Go's JSON unmarshaling)
/// so the core enforces the documented refusal order without leaking collection
/// existence.
#[derive(Debug, serde::Deserialize)]
pub struct CollectionNacRelationshipRequest {
    /// Collection name.
    #[serde(default, rename = "Collection")]
    pub collection: String,
    /// Relation name (`reader` only).
    #[serde(default, rename = "Relation")]
    pub relation: String,
    /// Target actor DID (named DID only, never `*`).
    #[serde(default, rename = "TargetActor")]
    pub target_actor: String,
}

#[derive(Debug, serde::Serialize)]
pub struct SourcePermissionResponse {
    pub changed: bool,
}

/// Source grants are always staged in the caller's existing transaction.
pub async fn change_source_permission(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<query::txn::SourcePermission>,
) -> crate::Result<Json<SourcePermissionResponse>> {
    let context = super::txn_header::txn_context(&identity, &headers)?
        .ok_or_else(|| HttpError::BadRequest("x-defradb-tx is required".into()))?
        .with_dac_bypass(false);
    if identity.did().is_none() || !context.authorization_valid_now() {
        return Err(HttpError::Unauthorized("authentication required".into()));
    }
    let changed = state
        .executor
        .change_nac_source_permission_as(&context, &body)
        .await?;
    Ok(Json(SourcePermissionResponse { changed }))
}

/// Go's `client.AddActorRelationshipResult`.
#[derive(Debug, serde::Serialize)]
pub struct AddActorRelationshipResult {
    #[serde(rename = "ExistedAlready")]
    pub existed_already: bool,
}

/// Go's `client.DeleteActorRelationshipResult`.
#[derive(Debug, serde::Serialize)]
pub struct DeleteActorRelationshipResult {
    #[serde(rename = "RecordFound")]
    pub record_found: bool,
}

/// Go's `client.NACStatusResult`.
#[derive(Debug, serde::Serialize)]
pub struct NacStatusResult {
    #[serde(rename = "Status")]
    pub status: String,
}

/// Request body for enabling NAC (Go-compatible format).
#[derive(Debug, serde::Deserialize)]
pub struct EnableNacRequest {
    /// The owner DID to initialize NAC with.
    #[serde(rename = "OwnerDID")]
    pub owner_did: String,
}

/// POST /api/v0/acp/node/enable
///
/// Enable NAC with the given owner identity.
/// Go DefraDB format: `{"OwnerDID": "did:key:..."}`
///
/// The caller must authenticate as the owner DID being registered.
/// This prevents unauthorized parties from hijacking NAC initialization.
pub async fn enable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<EnableNacRequest>,
) -> crate::Result<impl IntoResponse> {
    let nac = state.require_nac()?;

    let owner = identity::Did::new(&body.owner_did)
        .map_err(|e| HttpError::BadRequest(format!("invalid OwnerDID: {}", e)))?;

    let caller = identity
        .did()
        .cloned()
        .ok_or_else(|| HttpError::Forbidden("authentication required to enable NAC".into()))?;

    if caller != owner {
        tracing::warn!(
            caller = %caller,
            owner = %owner,
            "NAC enable rejected: caller identity does not match OwnerDID"
        );
        return Err(HttpError::Forbidden(
            "caller identity must match OwnerDID".into(),
        ));
    }

    nac.enable(&owner).await.map_err(|e| {
        tracing::warn!(error = %e, "NAC enable operation failed");
        http_error_from_operation(e)
    })?;

    Ok(axum::http::StatusCode::OK.into_response())
}
/// GET /api/v0/acp/node/status. Go's `acpHandler.GetNACStatus`.
pub async fn get_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<NacStatusResult>> {
    let status = state.executor.nac_status_as(&identity.context()).await?;
    Ok(Json(NacStatusResult {
        status: status.to_string(),
    }))
}

/// Query for GET /api/v0/acp/node/explain.
#[derive(Debug, serde::Deserialize)]
pub struct ExplainQuery {
    pub subject: String,
}

/// `GET /api/v0/acp/node/explain?subject=<did>`: every way the subject holds
/// each node permission. The core allows the subject itself, an admin, or a
/// caller holding `NacStatus`, as the embedded `ScopedNode::explain_nac_subject`.
pub async fn explain_subject(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    axum::extract::Query(query): axum::extract::Query<ExplainQuery>,
) -> crate::Result<Json<Vec<acp::nac::PermissionProvenance>>> {
    Ok(Json(
        state
            .executor
            .explain_nac_subject_as(&identity.context(), &query.subject)
            .await?,
    ))
}

/// POST /api/v0/acp/node/relationship. Go's
/// `acpHandler.AddNACActorRelationship`.
pub async fn go_add_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<GoNacRelationshipRequest>,
) -> crate::Result<Json<AddActorRelationshipResult>> {
    Ok(Json(add_relationship(&state, &identity, &body).await?))
}

/// POST /api/v0/acp/node/relationships
///
/// Add several NAC relationships in one request, in order. Every entry is
/// validated before any write runs; a later backend error stops the request
/// without undoing the entries before it.
pub async fn go_add_relationships(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(bodies): Json<Vec<GoNacRelationshipRequest>>,
) -> crate::Result<Json<Vec<AddActorRelationshipResult>>> {
    bodies.iter().try_for_each(validate_add_relationship)?;
    let mut results = Vec::with_capacity(bodies.len());
    for body in &bodies {
        results.push(add_relationship(&state, &identity, body).await?);
    }
    Ok(Json(results))
}

/// Validate one add-relationship entry before any of the batch is written: a
/// target given, the relation a NAC relation other than "owner", then the
/// target a DID or `*`. These checks run ahead of everything the core checks
/// first (NAC set up, the caller's permission, NAC on, an identity), so the
/// batch route, which Go does not have, reports an entry's own error first;
/// the single routes keep Go's order.
fn validate_add_relationship(body: &GoNacRelationshipRequest) -> crate::Result<()> {
    if body.target_actor.is_empty() {
        return Err(HttpError::BadRequest(
            "acp relationship target actor must not be empty".to_string(),
        ));
    }
    if !acp::is_valid_nac_relation(&body.relation) || body.relation == "owner" {
        return Err(HttpError::BadRequest(
            "relation not in resource".to_string(),
        ));
    }
    if body.target_actor == "*" || identity::Did::new(&body.target_actor).is_ok() {
        return Ok(());
    }
    Err(HttpError::BadRequest("actor must be a valid did".into()))
}

async fn add_relationship(
    state: &AppState,
    identity: &ExtractIdentity,
    body: &GoNacRelationshipRequest,
) -> crate::Result<AddActorRelationshipResult> {
    let existed_already = state
        .executor
        .add_nac_actor_relationship_as(&identity.context(), &body.relation, &body.target_actor)
        .await?;
    Ok(AddActorRelationshipResult { existed_already })
}

/// DELETE /api/v0/acp/node/relationship. Go's
/// `acpHandler.DeleteNACActorRelationship`.
pub async fn go_remove_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<GoNacRelationshipRequest>,
) -> crate::Result<Json<DeleteActorRelationshipResult>> {
    let record_found = state
        .executor
        .delete_nac_actor_relationship_as(&identity.context(), &body.relation, &body.target_actor)
        .await?;
    Ok(Json(DeleteActorRelationshipResult { record_found }))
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

/// POST /api/v0/acp/collection/relationship. Grant `reader` on a collection to
/// a named DID (`defra.acp.nac_collection_scope.grants`).
pub async fn add_collection_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Bytes,
) -> crate::Result<Json<AddActorRelationshipResult>> {
    let body: CollectionNacRelationshipRequest = required_object_body(&body)?;
    let context = super::txn_header::call_context(&identity, &headers)?;
    let existed_already = state
        .executor
        .add_nac_collection_relationship_as(
            &context,
            &body.collection,
            &body.relation,
            &body.target_actor,
        )
        .await?;
    Ok(Json(AddActorRelationshipResult { existed_already }))
}

/// DELETE /api/v0/acp/collection/relationship. Revoke `reader` on a collection
/// from a named DID (`defra.acp.nac_collection_scope.revoke`).
pub async fn remove_collection_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Bytes,
) -> crate::Result<Json<DeleteActorRelationshipResult>> {
    let body: CollectionNacRelationshipRequest = required_object_body(&body)?;
    let context = super::txn_header::call_context(&identity, &headers)?;
    let record_found = state
        .executor
        .delete_nac_collection_relationship_as(
            &context,
            &body.collection,
            &body.relation,
            &body.target_actor,
        )
        .await?;
    Ok(Json(DeleteActorRelationshipResult { record_found }))
}

/// POST /api/v0/acp/node/disable. Go's `acpHandler.DisableNAC`.
pub async fn disable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<()>> {
    state.executor.disable_nac_as(&identity.context()).await?;
    Ok(Json(()))
}

/// POST /api/v0/acp/node/re-enable. Go's `acpHandler.ReEnableNAC`.
pub async fn re_enable(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<()>> {
    state.executor.re_enable_nac_as(&identity.context()).await?;
    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockQueryExecutor;
    use crate::router::AppStateBuilder;
    use query::executor::QueryExecutor;
    use std::sync::Arc;

    fn relationship(relation: &str, target_actor: &str) -> GoNacRelationshipRequest {
        GoNacRelationshipRequest {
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
        let omitted: CollectionNacRelationshipRequest =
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
