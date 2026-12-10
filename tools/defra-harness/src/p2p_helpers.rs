//! Shared P2P test utilities: address extraction and waits for replicated
//! documents.

use rapidhash::{HashMapExt, RapidHashMap};
use std::time::Duration;

use serde_json::Value;

use crate::{poll_until, DefraClient, TestCluster};

/// Standard timeout for P2P operations.
pub const P2P_TIMEOUT: Duration = Duration::from_secs(15);

/// Standard poll interval for P2P replication checks.
pub const P2P_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Extract the peer ID from a node's p2p_info response.
pub fn extract_peer_id(cluster: &TestCluster, node_index: usize) -> String {
    let client = cluster.client(node_index);
    let info = client.p2p_info().expect("failed to get p2p info");
    let addr = info
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_str())
        .expect("node has no P2P address");
    peer_id_of(addr).to_string()
}

/// The peer ID in a node's address: before the `@` of a Rust node's pinc
/// address (`<peer id>@<udp address>`), after the `/p2p/` of a Go node's
/// multiaddr.
fn peer_id_of(addr: &str) -> &str {
    if let Some((peer_id, _)) = addr.split_once('@') {
        return peer_id;
    }
    match addr.rfind("/p2p/") {
        Some(pos) => &addr[pos + 5..],
        None => addr,
    }
}

/// Extract the full P2P address string from a node.
pub fn extract_p2p_addr(cluster: &TestCluster, node_index: usize) -> String {
    let client = cluster.client(node_index);
    let info = client.p2p_info().expect("failed to get p2p info");
    info.as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_str())
        .expect("node has no P2P address")
        .to_string()
}

/// Extract the full P2P address string from a node using an identity key.
///
/// Use this for NAC-enabled nodes where p2p_info requires authorization.
pub fn extract_p2p_addr_with_identity(
    cluster: &TestCluster,
    node_index: usize,
    hex_key: &str,
) -> String {
    let client = cluster.client(node_index);
    let info = client
        .p2p_info_with_identity(hex_key)
        .expect("failed to get p2p info");
    info.as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_str())
        .expect("node has no P2P address")
        .to_string()
}

/// Extract a document ID from a GraphQL mutation result.
///
/// Handles both array and object response formats:
/// - `{"create_Foo": [{"_docID": "..."}]}`
/// - `{"create_Foo": {"_docID": "..."}}`
pub fn extract_doc_id(result: &Value, mutation_name: &str) -> String {
    result[mutation_name]
        .as_array()
        .and_then(|arr| arr.first())
        .or_else(|| {
            result[mutation_name]
                .as_object()
                .map(|_| &result[mutation_name])
        })
        .and_then(|v| v.get("_docID"))
        .and_then(|v| v.as_str())
        .expect("could not extract _docID")
        .to_string()
}

/// Wait until the given collection has at least `count` documents on a node.
pub async fn wait_for_doc_count(client: &DefraClient, collection: &str, count: usize) {
    let query = format!("query {{ {} {{ _docID }} }}", collection);
    let client_ref = client;
    poll_until(
        || {
            let result = client_ref.query(&query).unwrap_or_default();
            result[collection]
                .as_array()
                .map(|arr| arr.len() >= count)
                .unwrap_or(false)
        },
        P2P_TIMEOUT,
        P2P_POLL_INTERVAL,
        &format!(
            "{} docs did not appear in {} within timeout",
            count, collection
        ),
    )
    .await;
}

/// Wait until replication produces docs with specific field values.
pub async fn wait_for_field_values(
    client: &DefraClient,
    collection: &str,
    expected: &RapidHashMap<String, i64>,
) {
    let query = format!("query {{ {} {{ name age }} }}", collection);
    let client_ref = client;
    let expected_clone = expected.clone();
    poll_until(
        || {
            let result = client_ref.query(&query).unwrap_or_default();
            let arr = match result[collection].as_array() {
                Some(a) => a,
                None => return false,
            };
            let mut found: RapidHashMap<String, i64> = RapidHashMap::new();
            for u in arr {
                if let (Some(name), Some(age)) = (u["name"].as_str(), u["age"].as_i64()) {
                    found.insert(name.to_string(), age);
                }
            }
            expected_clone
                .iter()
                .all(|(name, age)| found.get(name) == Some(age))
        },
        Duration::from_secs(30),
        P2P_POLL_INTERVAL,
        &format!(
            "expected field values did not replicate to {} within timeout",
            collection
        ),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::peer_id_of;

    #[test]
    fn the_peer_id_is_read_from_a_pinc_address_and_from_a_multiaddr() {
        assert_eq!(peer_id_of("12D3KooWPinc@127.0.0.1:9171"), "12D3KooWPinc");
        assert_eq!(
            peer_id_of("/ip4/127.0.0.1/tcp/9171/p2p/12D3KooWGo"),
            "12D3KooWGo"
        );
        assert_eq!(peer_id_of("12D3KooWBare"), "12D3KooWBare");
    }
}
