//! P2P HTTP client methods

use defra_p2p_adapter::{
    ExplicitReplayCapabilityInput, RemoteManageOp, RemoteManageQueryOp, ReplicationFilters,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::HttpClient;
use crate::error::Result;

/// Body for a relayed mutating management request (mirrors `ManageRequestBody`).
#[derive(Debug, Serialize)]
struct ManageRequestBody<'a> {
    #[serde(rename = "Target")]
    target: &'a str,
    #[serde(rename = "AuthToken")]
    auth_token: &'a str,
    #[serde(rename = "Op")]
    op: RemoteManageOp,
}

/// Body for a relayed read-only management query (mirrors `ManageQueryRequestBody`).
#[derive(Debug, Serialize)]
struct ManageQueryRequestBody<'a> {
    #[serde(rename = "Target")]
    target: &'a str,
    #[serde(rename = "AuthToken")]
    auth_token: &'a str,
    #[serde(rename = "Op")]
    op: RemoteManageQueryOp,
}

/// P2P replicator info
#[derive(Debug, Deserialize, Serialize)]
pub struct P2pReplicatorInfo {
    /// Peer ID
    #[serde(rename = "ID", alias = "id", default)]
    pub id: Option<String>,

    /// Collections being replicated
    #[serde(
        rename = "CollectionIDs",
        alias = "collections",
        alias = "Collections",
        default
    )]
    pub collections: Vec<String>,

    /// Peer addresses. Older Rust responses use a singular string or null.
    #[serde(
        rename = "Addresses",
        alias = "address",
        alias = "Address",
        default,
        deserialize_with = "deserialize_addresses"
    )]
    pub addresses: Vec<String>,

    /// Active=0, Inactive=1.
    #[serde(rename = "Status", alias = "status", default)]
    pub status: Option<u8>,

    /// Last time the replicator status changed.
    #[serde(
        rename = "LastStatusChange",
        alias = "LastStatusChange",
        alias = "lastStatusChange",
        alias = "last_status_change",
        default
    )]
    pub last_status_change: Option<String>,

    /// Optional per-collection filtered-replication predicates (Rust extension).
    #[serde(
        rename = "Filters",
        alias = "filters",
        default,
        skip_serializing_if = "ReplicationFilters::is_empty"
    )]
    pub filters: ReplicationFilters,
}

/// Accept the current address array and the older singular string or null.
fn deserialize_addresses<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::String(address) => Ok(vec![address]),
        serde_json::Value::Array(_) => {
            serde_json::from_value(value).map_err(serde::de::Error::custom)
        }
        _ => Err(serde::de::Error::invalid_type(
            serde::de::Unexpected::Other("address value"),
            &"an address array, string or null",
        )),
    }
}

/// P2P replicator request (Go-compatible format).
#[derive(Debug, Serialize)]
pub struct P2pReplicatorRequest {
    #[serde(rename = "Collections")]
    pub collections: Vec<String>,
    #[serde(rename = "Addresses")]
    pub addresses: Vec<String>,
    #[serde(
        rename = "ExplicitReplayCapabilities",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
    #[serde(
        rename = "Filters",
        skip_serializing_if = "ReplicationFilters::is_empty"
    )]
    pub filters: ReplicationFilters,
}

impl HttpClient {
    pub async fn p2p_replicator_add(
        &self,
        collections: &[String],
        address: Option<&str>,
        filters: ReplicationFilters,
        explicit_replay_capabilities: &[ExplicitReplayCapabilityInput],
    ) -> Result<()> {
        let url = format!("{}/api/v0/p2p/replicators", self.base_url);
        let addresses = address.map(|s| vec![s.to_string()]).unwrap_or_default();
        let body = serde_json::to_string(&P2pReplicatorRequest {
            collections: collections.to_vec(),
            addresses,
            explicit_replay_capabilities: explicit_replay_capabilities.to_vec(),
            filters,
        })?;
        self.request_void("POST", &url, Some(&body)).await
    }

    pub async fn p2p_document_sync(&self, collection_name: &str, doc_ids: &[String]) -> Result<()> {
        let url = format!("{}/api/v0/p2p/documents/sync", self.base_url);
        let body = serde_json::to_string(&serde_json::json!({
            "collectionName": collection_name,
            "docIDs": doc_ids,
        }))?;
        self.request_void("POST", &url, Some(&body)).await
    }

    pub async fn p2p_collection_sync_versions(&self, version_ids: &[String]) -> Result<()> {
        let url = format!("{}/api/v0/p2p/collections/sync-versions", self.base_url);
        let body = serde_json::to_string(&serde_json::json!({
            "versionIDs": version_ids,
        }))?;
        self.request_void("POST", &url, Some(&body)).await
    }

    /// Ask every connected peer for the document policy `policy_id`.
    pub async fn p2p_policy_fetch(&self, policy_id: &str) -> Result<serde_json::Value> {
        let url = format!("{}/api/v0/p2p/policies/fetch", self.base_url);
        let body = serde_json::to_string(&serde_json::json!({ "PolicyID": policy_id }))?;
        self.request_json("POST", &url, Some(&body)).await
    }

    /// The last policy exchange with each peer.
    pub async fn p2p_policy_status(&self) -> Result<serde_json::Value> {
        let url = format!("{}/api/v0/p2p/policies", self.base_url);
        self.request_json("GET", &url, None).await
    }

    pub async fn p2p_collection_sync_branchable(&self, collection_id: &str) -> Result<()> {
        let url = format!("{}/api/v0/p2p/collections/sync-branchable", self.base_url);
        let body = serde_json::to_string(&serde_json::json!({
            "collectionID": collection_id,
        }))?;
        self.request_void("POST", &url, Some(&body)).await
    }

    /// Relay a mutating management request to a P2P-only peer via this node.
    ///
    /// `target` is the peer address this node dials; `auth_token` is the
    /// caller-minted JWT (`aud` = target peer-id).
    pub async fn p2p_manage(
        &self,
        target: &str,
        auth_token: &str,
        op: RemoteManageOp,
    ) -> Result<()> {
        let url = format!("{}/api/v0/p2p/manage", self.base_url);
        let body = serde_json::to_string(&ManageRequestBody {
            target,
            auth_token,
            op,
        })?;
        self.request_void("POST", &url, Some(&body)).await
    }

    /// Relay a read-only management query to a P2P-only peer via this node.
    pub async fn p2p_manage_query(
        &self,
        target: &str,
        auth_token: &str,
        op: RemoteManageQueryOp,
    ) -> Result<ManageQueryResultResponse> {
        let url = format!("{}/api/v0/p2p/manage/query", self.base_url);
        let body = serde_json::to_string(&ManageQueryRequestBody {
            target,
            auth_token,
            op,
        })?;
        self.request_json("POST", &url, Some(&body)).await
    }
}

/// Deserializable mirror of `RemoteManageQueryResult` for client responses.
///
/// The server-side `RemoteManageQueryResult` is serialize-only (it embeds a
/// response type), so the client needs its own deserializable shape.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "Kind")]
pub enum ManageQueryResultResponse {
    Replicators {
        replicators: Vec<P2pReplicatorInfo>,
    },
    Strings {
        values: Vec<String>,
    },
    Documents {
        documents: Vec<ManageDocRefResponse>,
    },
}

/// Deserializable mirror of `RemoteManageDocRef` for `Documents` query responses.
#[derive(Debug, Deserialize, Serialize)]
pub struct ManageDocRefResponse {
    pub collection: String,
    pub doc_id: String,
}

/// Mint an actor JWT for a P2P management request.
///
/// `private_key_hex` is the caller's identity private key (32-byte secp256k1 or
/// 64-byte ed25519, hex-encoded). `target_peer_id` becomes the token audience so
/// the target node (B) can reject tokens minted for any other peer.
pub fn mint_manage_token(private_key_hex: &str, target_peer_id: &str) -> Result<String> {
    let key_bytes = hex::decode(private_key_hex)
        .map_err(|e| crate::error::Error::InvalidIdentity(format!("invalid hex: {e}")))?;
    let id = super::super::raw_identity_from_key_bytes("manage", &key_bytes)?;

    let token_bytes = identity::new_token(
        &id,
        std::time::Duration::from_secs(15 * 60),
        Some(target_peer_id.to_string()),
        None,
    )
    .map_err(|e| {
        crate::error::Error::InvalidIdentity(format!("failed to mint manage token: {e}"))
    })?;

    String::from_utf8(token_bytes)
        .map_err(|e| crate::error::Error::InvalidIdentity(format!("token is not valid UTF-8: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replicator_info_accepts_go_status_fields() {
        let json = r#"{"ID":"peer-1","Addresses":["d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000"],"CollectionIDs":["Users"],"Status":1,"LastStatusChange":"2026-04-26T10:00:00Z"}"#;
        let info: P2pReplicatorInfo = serde_json::from_str(json).unwrap();

        assert_eq!(info.id.as_deref(), Some("peer-1"));
        assert_eq!(info.collections, vec!["Users"]);
        assert_eq!(info.status, Some(1));
        assert_eq!(
            info.last_status_change.as_deref(),
            Some("2026-04-26T10:00:00Z")
        );
    }

    #[test]
    fn replicator_info_accepts_manage_query_go_fields() {
        let json = r#"{"ID":"peer-1","CollectionIDs":["Users"],"Addresses":["d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000"],"Status":0,"LastStatusChange":"2026-04-26T10:00:00Z"}"#;
        let info: P2pReplicatorInfo = serde_json::from_str(json).unwrap();

        assert_eq!(
            info.last_status_change.as_deref(),
            Some("2026-04-26T10:00:00Z")
        );
    }

    #[test]
    fn replicator_info_accepts_singular_and_null_addresses() {
        let singular = r#"{"id":"peer-1","collections":["Users"],"address":"d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000","status":0}"#;
        let info: P2pReplicatorInfo = serde_json::from_str(singular).unwrap();
        assert_eq!(
            info.addresses,
            vec![
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000"
                    .to_string()
            ]
        );

        let null = r#"{"id":"peer-1","collections":["Users"],"address":null,"status":0}"#;
        let info: P2pReplicatorInfo = serde_json::from_str(null).unwrap();
        assert!(info.addresses.is_empty());
    }

    #[test]
    fn replicator_info_deserializes_filters() {
        let json = r#"{"ID":"d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a","CollectionIDs":["users"],"Addresses":[],"Status":0,"LastStatusChange":"0001-01-01T00:00:00Z","Filters":{"users":{"Field":"agent_did","Value":"did:key:alice"}}}"#;
        let info: P2pReplicatorInfo = serde_json::from_str(json).unwrap();

        let filter = info.filters.get("users").expect("users filter present");
        assert_eq!(filter.field, "agent_did");
        assert_eq!(filter.value, serde_json::json!("did:key:alice"));

        let json_no_filters = r#"{"ID":"d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a","CollectionIDs":["users"],"Addresses":[],"Status":0,"LastStatusChange":"0001-01-01T00:00:00Z"}"#;
        let info_no_filters: P2pReplicatorInfo = serde_json::from_str(json_no_filters).unwrap();
        assert!(info_no_filters.filters.is_empty());
    }
}
