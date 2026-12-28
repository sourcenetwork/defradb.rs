//! ACP and NAC HTTP client methods

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use urlencoding::encode;

use super::HttpClient;
use crate::error::Result;

/// ACP policy create request (Go's `AddDACPolicy` route)
#[derive(Debug, Serialize)]
pub struct AcpAddPolicyRequest {
    pub policy: String,
}

/// ACP policy create response
#[derive(Debug, Deserialize, Serialize)]
pub struct AcpAddPolicyResponse {
    #[serde(rename = "PolicyID")]
    pub policy_id: String,
}

/// ACP policy info from list/describe
#[derive(Debug, Deserialize, Serialize)]
pub struct AcpPolicy {
    /// Policy ID
    #[serde(rename = "id", alias = "ID")]
    pub id: String,

    /// Policy name (if available)
    #[serde(rename = "name", alias = "Name", default)]
    pub name: Option<String>,

    /// Policy description (if available)
    #[serde(rename = "description", alias = "Description", default)]
    pub description: Option<String>,

    /// Resources defined in the policy
    #[serde(rename = "resources", alias = "Resources", default)]
    pub resources: Option<JsonValue>,

    /// Actor definitions
    #[serde(rename = "actor", alias = "Actor", default)]
    pub actor: Option<JsonValue>,

    /// Creation time (if available)
    #[serde(rename = "creationTime", alias = "CreationTime", default)]
    pub creation_time: Option<String>,
}

/// A document relationship request in Go's field names, which both servers
/// read.
fn doc_relationship_body(
    collection: &str,
    doc_id: &str,
    relation: &str,
    actor: &str,
) -> Result<String> {
    Ok(serde_json::to_string(&serde_json::json!({
        "CollectionName": collection,
        "DocID": doc_id,
        "Relation": relation,
        "TargetActor": actor,
    }))?)
}

/// NAC relationship request
#[derive(Debug, Serialize)]
pub struct NacRelationshipRequest {
    #[serde(rename = "Relation")]
    pub relation: String,
    #[serde(rename = "TargetActor")]
    pub actor: String,
}

/// Collection-level NAC relationship request
#[derive(Debug, Serialize)]
pub struct CollectionNacRelationshipRequest {
    #[serde(rename = "Collection")]
    pub collection: String,
    #[serde(rename = "Relation")]
    pub relation: String,
    #[serde(rename = "TargetActor")]
    pub actor: String,
}

impl HttpClient {
    pub async fn acp_add_policy(&self, policy: &str) -> Result<AcpAddPolicyResponse> {
        let url = self.acp_policy_url();
        let response = self.post_text(&url, policy, None).await?;
        if !response.status().is_success() {
            let status = response.status();
            let body_text = response
                .text()
                .await
                .unwrap_or_else(|e| format!("[failed to read body: {}]", e));
            if let Ok(err) = serde_json::from_str::<super::types::ErrorResponse>(&body_text) {
                return Err(crate::error::Error::Server(err.error));
            }
            return Err(crate::error::Error::Server(format!(
                "HTTP {}: {}",
                status,
                body_text.trim()
            )));
        }
        let result: AcpAddPolicyResponse = response.json().await?;
        Ok(result)
    }

    /// Submit `record`, a policy revision its owner signed (a genesis or a
    /// later revision), as hex; the revision as the node stores it.
    pub async fn acp_add_signed_policy(&self, record: &str) -> Result<acp::PolicyRevisionInfo> {
        let url = format!("{}/api/v0/acp/document/policy/signed", self.base_url);
        self.post_json(&url, &serde_json::json!({ "Record": record }))
            .await
    }

    /// Publish `policy` as a revision of `policy_id` following `follows`, or
    /// the current revision.
    pub async fn acp_publish_policy_revision(
        &self,
        policy_id: &str,
        follows: Option<&str>,
        policy: &str,
    ) -> Result<acp::PolicyRevisionInfo> {
        let mut url = format!(
            "{}/api/v0/acp/document/policy/{}/revision",
            self.base_url,
            encode(policy_id)
        );
        if let Some(follows) = follows {
            url.push_str(&format!("?follows={}", encode(follows)));
        }
        let response = self.post_text(&url, policy, None).await?;
        if !response.status().is_success() {
            let status = response.status();
            let body_text = response
                .text()
                .await
                .unwrap_or_else(|e| format!("[failed to read body: {}]", e));
            if let Ok(err) = serde_json::from_str::<super::types::ErrorResponse>(&body_text) {
                return Err(crate::error::Error::Server(err.error));
            }
            return Err(crate::error::Error::Server(format!(
                "HTTP {}: {}",
                status,
                body_text.trim()
            )));
        }
        let revision: acp::PolicyRevisionInfo = response.json().await?;
        Ok(revision)
    }

    /// Every revision of `policy_id` the node holds.
    pub async fn acp_policy_revisions(
        &self,
        policy_id: &str,
    ) -> Result<Vec<acp::PolicyRevisionInfo>> {
        let url = format!(
            "{}/api/v0/acp/document/policy/{}/revisions",
            self.base_url,
            encode(policy_id)
        );
        self.request_json("GET", &url, None).await
    }

    pub async fn acp_relationship_operations(
        &self,
        policy_id: &str,
    ) -> Result<Vec<acp::RelationshipOperationInfo>> {
        let url = format!(
            "{}/api/v0/acp/document/policy/{}/operations",
            self.base_url,
            encode(policy_id)
        );
        self.request_json("GET", &url, None).await
    }

    pub async fn acp_bump_collection(
        &self,
        collection: &str,
        revision: Option<&str>,
    ) -> Result<acp::CollectionBumpInfo> {
        let mut url = format!(
            "{}/api/v0/acp/document/collection/{}/bump",
            self.base_url,
            encode(collection)
        );
        if let Some(revision) = revision {
            url.push_str(&format!("?revision={}", encode(revision)));
        }
        self.request_json("POST", &url, None).await
    }

    /// Stamp `doc_id` of `collection` as the caller; the stamp's CID.
    pub async fn acp_finalize_document(&self, collection: &str, doc_id: &str) -> Result<String> {
        let url = format!(
            "{}/api/v0/acp/document/collection/{}/document/{}/finalize",
            self.base_url,
            encode(collection),
            encode(doc_id)
        );
        let answer: serde_json::Value = self.request_json("POST", &url, None).await?;
        Ok(answer
            .get("CID")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    pub async fn acp_get_policy(&self, policy_id: &str) -> Result<AcpPolicy> {
        let url = format!("{}/api/v0/acp/policy/{}", self.base_url, encode(policy_id));
        self.request_json("GET", &url, None).await
    }

    pub async fn acp_doc_relationship_add(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        actor: &str,
        txn: Option<&str>,
    ) -> Result<JsonValue> {
        let body = doc_relationship_body(collection, doc_id, relation, actor)?;
        if txn.is_none() {
            let url = format!("{}/api/v0/acp/document/relationship", self.base_url);
            return self.request_json("POST", &url, Some(&body)).await;
        }
        self.send(
            net::http::Method::POST,
            "acp/document/relationship",
            &[],
            Some(body),
            txn,
        )
        .await?
        .json()
        .await
    }

    pub async fn acp_doc_relationship_delete(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        actor: &str,
        txn: Option<&str>,
    ) -> Result<JsonValue> {
        let body = doc_relationship_body(collection, doc_id, relation, actor)?;
        if txn.is_none() {
            let url = format!("{}/api/v0/acp/document/relationship", self.base_url);
            return self.request_json("DELETE", &url, Some(&body)).await;
        }
        self.send(
            net::http::Method::DELETE,
            "acp/document/relationship",
            &[],
            Some(body),
            txn,
        )
        .await?
        .json()
        .await
    }

    pub async fn nac_add_relationship(&self, relation: &str, actor: &str) -> Result<JsonValue> {
        let url = format!("{}/api/v0/acp/node/relationship", self.base_url);
        let body = serde_json::to_string(&NacRelationshipRequest {
            relation: relation.to_string(),
            actor: actor.to_string(),
        })?;
        self.request_json("POST", &url, Some(&body)).await
    }

    pub async fn nac_remove_relationship(&self, relation: &str, actor: &str) -> Result<JsonValue> {
        let url = format!("{}/api/v0/acp/node/relationship", self.base_url);
        let body = serde_json::to_string(&NacRelationshipRequest {
            relation: relation.to_string(),
            actor: actor.to_string(),
        })?;
        self.request_json("DELETE", &url, Some(&body)).await
    }

    pub async fn nac_add_collection_relationship(
        &self,
        collection: &str,
        relation: &str,
        actor: &str,
        txn: Option<&str>,
    ) -> Result<JsonValue> {
        let body = serde_json::to_string(&CollectionNacRelationshipRequest {
            collection: collection.to_string(),
            relation: relation.to_string(),
            actor: actor.to_string(),
        })?;
        if txn.is_none() {
            let url = format!("{}/api/v0/acp/collection/relationship", self.base_url);
            return self.request_json("POST", &url, Some(&body)).await;
        }
        self.send(
            net::http::Method::POST,
            "acp/collection/relationship",
            &[],
            Some(body),
            txn,
        )
        .await?
        .json()
        .await
    }

    pub async fn nac_remove_collection_relationship(
        &self,
        collection: &str,
        relation: &str,
        actor: &str,
        txn: Option<&str>,
    ) -> Result<JsonValue> {
        let body = serde_json::to_string(&CollectionNacRelationshipRequest {
            collection: collection.to_string(),
            relation: relation.to_string(),
            actor: actor.to_string(),
        })?;
        if txn.is_none() {
            let url = format!("{}/api/v0/acp/collection/relationship", self.base_url);
            return self.request_json("DELETE", &url, Some(&body)).await;
        }
        self.send(
            net::http::Method::DELETE,
            "acp/collection/relationship",
            &[],
            Some(body),
            txn,
        )
        .await?
        .json()
        .await
    }

    /// Stage one edge of a node permission's source graph in transaction
    /// `txn_id`, `POST /api/v0/acp/node/source-permission`: `{"changed": …}`.
    pub async fn nac_change_source_permission(
        &self,
        txn_id: &str,
        edge: &query::txn::SourcePermission,
    ) -> Result<JsonValue> {
        let url = format!("{}/api/v0/acp/node/source-permission", self.base_url);
        let body = serde_json::to_string(edge)?;
        let response = self
            .txn_json_text(net::http::Method::POST, &url, &body, txn_id)
            .await?;
        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }
        response.json().await
    }

    /// Every way `subject` holds each node permission,
    /// `GET /api/v0/acp/node/explain`.
    pub async fn nac_explain(&self, subject: &str) -> Result<JsonValue> {
        let url = format!(
            "{}/api/v0/acp/node/explain?subject={}",
            self.base_url,
            encode(subject)
        );
        self.request_json("GET", &url, None).await
    }
}
