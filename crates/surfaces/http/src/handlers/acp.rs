//! ACP (Access Control Policy) endpoint handlers: each reads the request and
//! runs the operation both the HTTP and the P2P API serve, from
//! `db::client::serve`.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use db::client::serve;
use db::client::wire::{
    DocDecisionAnswer, DocDecisionBody, DocRelationshipAddedAnswer, DocRelationshipBody,
    DocRelationshipDeletedAnswer, OwnDocumentsAnswer, OwnDocumentsBody, PolicyAnswer,
    PolicyIdAnswer,
};
use serde::Deserialize;

use super::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// The add-policy route's query: the caller's nonce, which a remote ACP
/// (vera.rs) derives the policy ID from. Go sends none.
#[derive(Debug, Default, Deserialize)]
pub struct AddPolicyQuery {
    /// 64 hexadecimal characters.
    #[serde(default)]
    pub nonce: Option<String>,
}

/// `POST /api/v0/acp/document/policy`. Go's `acpHandler.AddDACPolicy`: the raw
/// policy text is the body.
pub async fn add_policy(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(query): Query<AddPolicyQuery>,
    body: String,
) -> crate::Result<Json<PolicyIdAnswer>> {
    let (executor, nonce) = (state.executor.as_ref(), query.nonce.as_deref());
    Ok(Json(
        serve::add_policy(executor, &identity.context(), &body, nonce).await?,
    ))
}

/// `GET /api/v0/acp/policy`
pub async fn list_policies(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<Vec<PolicyAnswer>>> {
    Ok(Json(
        serve::list_policies(state.executor.as_ref(), &identity.context()).await?,
    ))
}

/// `GET /api/v0/acp/policy/{id}`
pub async fn get_policy(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Path(id): Path<String>,
) -> crate::Result<Json<PolicyAnswer>> {
    Ok(Json(
        serve::get_policy(state.executor.as_ref(), &identity.context(), &id).await?,
    ))
}

/// `GET /api/v0/acp/status`
pub async fn get_status(
    State(state): State<AppState>,
    identity: ExtractIdentity,
) -> crate::Result<Json<acp::LightClientStatus>> {
    Ok(Json(
        serve::document_acp_status(state.executor.as_ref(), &identity.context()).await?,
    ))
}

/// `POST /api/v0/acp/document/is-owner`
pub async fn own_documents(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<OwnDocumentsBody>,
) -> crate::Result<Json<OwnDocumentsAnswer>> {
    if identity.did().is_none() {
        return Err(crate::HttpError::Unauthorized(
            "authentication required".into(),
        ));
    }
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::own_documents(state.executor.as_ref(), &context, &body).await?,
    ))
}

/// `POST /api/v0/acp/document/decide`
pub async fn decide_doc_access(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(body): Json<DocDecisionBody>,
) -> crate::Result<Json<DocDecisionAnswer>> {
    let client = state.require_document_acp_client()?.as_ref();
    Ok(Json(
        serve::decide_doc_access(client, &identity.context(), &body).await?,
    ))
}

/// `POST /api/v0/acp/document/relationship`
pub async fn add_doc_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<DocRelationshipBody>,
) -> crate::Result<Json<DocRelationshipAddedAnswer>> {
    let context = call_context(&identity, &headers)?;
    let client = state.require_document_acp_client()?.as_ref();
    Ok(Json(
        serve::add_doc_relationship(client, &context, &body).await?,
    ))
}

/// `POST /api/v0/acp/document/relationships`: several at once, the answers in
/// the order of the request.
pub async fn add_doc_relationships(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(bodies): Json<Vec<DocRelationshipBody>>,
) -> crate::Result<Json<Vec<DocRelationshipAddedAnswer>>> {
    let context = call_context(&identity, &headers)?;
    let client = state.require_document_acp_client()?.as_ref();
    Ok(Json(
        serve::add_doc_relationships(client, &context, &bodies).await?,
    ))
}

/// Query for GET /api/v0/acp/document/relationships.
#[derive(Debug, Deserialize)]
pub struct DocRelationshipsQuery {
    pub collection: String,
    #[serde(rename = "docID", alias = "doc_id")]
    pub doc_id: String,
}

#[derive(Debug, Deserialize)]
pub struct DocActorRelationshipQuery {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: String,
    pub relation: String,
    #[serde(rename = "targetActor")]
    pub target: String,
}

/// `GET /api/v0/acp/document/relationship`
pub async fn observe_doc_actor_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(query): Query<DocActorRelationshipQuery>,
) -> crate::Result<Json<bool>> {
    let client = state.require_document_acp_client()?.as_ref();
    let relationship = DocRelationshipBody {
        collection: query.collection,
        doc_id: query.doc_id,
        relation: query.relation,
        target_actor: query.target,
    };
    Ok(Json(
        serve::has_doc_relationship(client, &identity.context(), &relationship).await?,
    ))
}

/// `GET /api/v0/acp/document/relationships?collection=<name>&docID=<id>`
pub async fn list_doc_relationships(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(query): Query<DocRelationshipsQuery>,
) -> crate::Result<Json<Vec<acp::DocumentRelationship>>> {
    let client = state.require_document_acp_client()?.as_ref();
    Ok(Json(
        serve::list_doc_relationships(
            client,
            &identity.context(),
            &query.collection,
            &query.doc_id,
        )
        .await?,
    ))
}

/// `DELETE /api/v0/acp/document/relationship`
pub async fn remove_doc_relationship(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<DocRelationshipBody>,
) -> crate::Result<Json<DocRelationshipDeletedAnswer>> {
    let context = call_context(&identity, &headers)?;
    let client = state.require_document_acp_client()?.as_ref();
    Ok(Json(
        serve::delete_doc_relationship(client, &context, &body).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockClient, MockQueryExecutor};
    use crate::router::AppStateBuilder;
    use crate::HttpError;
    use query::executor::QueryExecutor;
    use std::sync::Arc;

    fn doc_relationship(relation: &str, target_actor: &str) -> DocRelationshipBody {
        DocRelationshipBody {
            collection: "Users".into(),
            doc_id: "bae-123".into(),
            relation: relation.into(),
            target_actor: target_actor.into(),
        }
    }

    #[test]
    fn doc_relationship_request_takes_gos_field_names() {
        let body: DocRelationshipBody = serde_json::from_value(serde_json::json!({
            "CollectionName": "Users",
            "DocID": "bae-123",
            "Relation": "reader",
            "TargetActor": "did:key:z6Mk",
        }))
        .unwrap();
        assert_eq!(body.collection, "Users");
        assert_eq!(body.doc_id, "bae-123");
        assert_eq!(body.relation, "reader");
        assert_eq!(body.target_actor, "did:key:z6Mk");
    }

    #[test]
    fn test_add_policy_response_serialize() {
        let response = PolicyIdAnswer {
            policy_id: "policy-123".to_string(),
        };
        let json = serde_json::to_string(&response).unwrap();
        assert!(json.contains("PolicyID"));
        assert!(json.contains("policy-123"));
    }

    #[test]
    fn test_policy_info_serialize() {
        let info = PolicyAnswer {
            id: "policy-123".to_string(),
            name: Some("Test Policy".to_string()),
            description: None,
            resources: None,
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains("policy-123"));
        assert!(json.contains("Test Policy"));
        // Should not contain null fields
        assert!(!json.contains("description"));
    }

    #[test]
    fn test_doc_decision_request_accepts_camel_and_snake_case() {
        let camel: DocDecisionBody = serde_json::from_str(
            r#"{
                "actor": "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
                "permission": "read",
                "policyID": "policy",
                "resourceName": "resource",
                "docID": "doc"
            }"#,
        )
        .unwrap();
        assert_eq!(camel.policy_id, "policy");
        assert_eq!(camel.resource_name, "resource");
        assert_eq!(camel.doc_id, "doc");

        let snake: DocDecisionBody = serde_json::from_str(
            r#"{
                "actor": "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
                "permission": "delete",
                "policy_id": "policy",
                "resource_name": "resource",
                "doc_id": "doc"
            }"#,
        )
        .unwrap();
        assert_eq!(snake.policy_id, "policy");
        assert_eq!(snake.resource_name, "resource");
        assert_eq!(snake.doc_id, "doc");
    }

    /// An applied change answers as Go does; a staged one adds where it
    /// waits and whether its actor was checked.
    #[test]
    fn a_staged_change_is_answered_with_its_place_and_an_applied_one_as_go() {
        let applied = db::RelationshipChange::Applied { existed: true };
        let add = DocRelationshipAddedAnswer::from(applied);
        assert_eq!(
            serde_json::to_value(&add).unwrap(),
            serde_json::json!({"ExistedAlready": true})
        );
        let change = db::RelationshipChange::Staged {
            seq: 7,
            authority_checked: false,
        };
        let add = DocRelationshipAddedAnswer::from(change);
        assert_eq!(
            serde_json::to_value(&add).unwrap(),
            serde_json::json!({
                "ExistedAlready": false,
                "Staged": {"Seq": 7, "AuthorityChecked": false}
            })
        );
        let delete = DocRelationshipDeletedAnswer::from(change);
        assert_eq!(
            serde_json::to_value(&delete).unwrap(),
            serde_json::json!({
                "RecordFound": true,
                "Staged": {"Seq": 7, "AuthorityChecked": false}
            })
        );
    }

    #[nuclei::test]
    async fn add_doc_relationships_delegates_every_item_in_order() {
        let client = Arc::new(MockClient::new());
        let state = AppStateBuilder::new(
            Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .with_client(Arc::clone(&client) as Arc<dyn db::Client>)
        .build();
        let requestor = identity::Did::new("did:key:requestor").unwrap();
        let identity = ExtractIdentity::from_did(Some(requestor));

        let Json(results) = add_doc_relationships(
            State(state),
            identity,
            HeaderMap::new(),
            Json(vec![
                doc_relationship("reader", "did:key:first"),
                doc_relationship("writer", "did:key:second"),
            ]),
        )
        .await
        .unwrap();

        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|result| !result.existed_already));
        assert_eq!(client.add_count(), 2);
    }

    #[nuclei::test]
    async fn add_doc_relationships_validates_every_item_before_writing() {
        let client = Arc::new(MockClient::new());
        let state = AppStateBuilder::new(
            Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .with_client(Arc::clone(&client) as Arc<dyn db::Client>)
        .build();
        let identity =
            ExtractIdentity::from_did(Some(identity::Did::new("did:key:requestor").unwrap()));

        let result = add_doc_relationships(
            State(state),
            identity,
            HeaderMap::new(),
            Json(vec![
                doc_relationship("reader", "did:key:first"),
                doc_relationship("owner", "did:key:second"),
            ]),
        )
        .await;

        assert!(matches!(result, Err(HttpError::BadRequest(_))));
        assert_eq!(client.add_count(), 0);
    }

    #[nuclei::test]
    async fn transaction_header_never_falls_back_to_an_unbound_backend() {
        let client = Arc::new(MockClient::new());
        let state = AppStateBuilder::new(
            Arc::new(MockQueryExecutor::new()) as Arc<dyn QueryExecutor>,
            edge::testing::edge(),
        )
        .with_client(Arc::clone(&client) as Arc<dyn db::Client>)
        .build();
        let identity =
            ExtractIdentity::from_did(Some(identity::Did::new("did:key:caller").unwrap()));
        let mut headers = HeaderMap::new();
        headers.insert("x-defradb-tx", "1".parse().unwrap());
        let result = add_doc_relationship(
            State(state),
            identity,
            headers,
            Json(doc_relationship("reader", "did:key:reader")),
        )
        .await;
        assert!(matches!(result, Err(HttpError::NotImplemented(_))));
        assert_eq!(client.add_count(), 0);
    }
}
