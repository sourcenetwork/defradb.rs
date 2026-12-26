#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup.rs"]
mod peer_backup;
#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup_chains.rs"]
mod peer_backup_chains;
#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup_ends.rs"]
mod peer_backup_ends;
#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup_limits.rs"]
mod peer_backup_limits;
#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup_places.rs"]
mod peer_backup_places;
#[cfg(feature = "http")]
#[path = "../tests/unit/peer_backup_raw.rs"]
mod peer_backup_raw;
#[path = "../tests/unit/peer_backup_store.rs"]
mod peer_backup_store;
#[path = "../tests/unit/peer_calls.rs"]
mod peer_calls;
#[path = "../tests/unit/peer_naming.rs"]
mod peer_naming;
#[path = "../tests/unit/peer_schema.rs"]
mod peer_schema;
#[path = "../tests/unit/peer_signing.rs"]
mod peer_signing;
#[path = "../tests/unit/peer_signing_limits.rs"]
mod peer_signing_limits;
#[path = "../tests/unit/peer_signing_streams.rs"]
mod peer_signing_streams;
#[path = "../tests/unit/peer_streams.rs"]
mod peer_streams;
#[path = "../tests/unit/peer_transactions.rs"]
mod peer_transactions;
#[path = "../tests/unit/p2p_selected_delivery.rs"]
mod selected_delivery;

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Once;
use std::time::{Duration, Instant};

use query::QueryResponse;
use serde_json::Value as JsonValue;

use super::{Node, PeerKeySource, PincConfig, SyncTuning};

fn init_tracing() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::from_default_env()
            .add_directive(tracing::Level::INFO.into());
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_test_writer()
            .try_init();
    });
}

fn test_p2p_config() -> PincConfig {
    PincConfig {
        bind: std::net::SocketAddr::from((IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        load_persisted_collections: false,
        peer_key: PeerKeySource::File,
        sync: SyncTuning::default(),
        ..Default::default()
    }
}

/// An open hub on loopback, running until the task is dropped. Topics and
/// the KMS key exchange reach peers only through one.
#[cfg(feature = "pinc-hub")]
async fn hub() -> (String, edge::Task<()>) {
    let seeds = defra_pinc::PeerSeeds::generate().expect("hub seed");
    let bind = std::net::SocketAddr::from((IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    let mut config = crate::PincHubConfig::new(seeds, bind);
    config.members = defra_pinc::PincAllowlistConfig::AcceptAll;
    let (ticket, _, task) = crate::spawn_pinc_hub(config, edge::testing::edge())
        .await
        .expect("hub");
    (ticket, task)
}

/// `test_p2p_config` on `hub`.
#[cfg(feature = "pinc-hub")]
fn hub_p2p_config(hub: &str) -> PincConfig {
    let mut config = test_p2p_config();
    config.hubs = vec![hub.to_owned()];
    config
}

fn desktop_like_streaming_p2p_config() -> PincConfig {
    let mut config = test_p2p_config();
    config.sync.max_concurrent_push_tasks = 32;
    config.sync.rate_limit_burst = 5_000;
    config.sync.rate_limit_rate = 500.0;
    config
}

fn persistent_p2p_config(secret_key_path: PathBuf) -> PincConfig {
    let mut config = test_p2p_config();
    config.secret_key_path = Some(secret_key_path);
    config.load_persisted_collections = true;
    config
}

fn unique_data_path(test_name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock should be after unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "defra-node-{test_name}-{}-{nanos}",
        std::process::id()
    ))
}

async fn build_persistent_p2p_node(data_path: PathBuf, secret_key_path: PathBuf) -> Node {
    Node::builder()
        .data_path(data_path)
        .with_pinc(persistent_p2p_config(secret_key_path))
        .build()
        .await
        .expect("build persistent P2P node")
}

async fn wait_for_listen_addr(node: &Node) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // Read as the node itself: with node ACP on, peer info is gated.
        let addrs = node
            .p2p_system()
            .expect("P2P should be enabled")
            .ops_for(&node.node_context())
            .listen_addresses()
            .await
            .expect("listen_addresses should succeed");
        if let Some(addr) = addrs.first() {
            return addr.clone();
        }
        assert!(
            Instant::now() < deadline,
            "node never exposed a P2P listen address"
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(100))
            .await;
    }
}

async fn wait_for_connected_peer(node: &Node) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let peers = node
            .p2p()
            .expect("P2P should be enabled")
            .connected_peers()
            .await
            .expect("connected_peers should succeed");
        if !peers.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "node never reported a connected peer"
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(100))
            .await;
    }
}

async fn wait_for_no_connected_peer(node: &Node) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let peers = node
            .p2p()
            .expect("P2P should be enabled")
            .connected_peers()
            .await
            .expect("connected_peers should succeed");
        if peers.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "node still reports a connected peer: {peers:?}"
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(100))
            .await;
    }
}

fn collection_len(data: &JsonValue, collection: &str) -> usize {
    data.get(collection)
        .and_then(|v| v.as_array())
        .map(|docs| docs.len())
        .unwrap_or(0)
}

async fn wait_for_collection_len(node: &Node, collection: &str, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let response = node
            .execute(&format!("query {{ {collection} {{ _docID name age }} }}"))
            .await;
        assert!(
            response.errors.is_empty(),
            "query returned errors: {:?}",
            response.errors
        );

        let len = response
            .data
            .as_ref()
            .map(|data| collection_len(data, collection))
            .unwrap_or(0);
        if len >= expected {
            return;
        }

        assert!(
            Instant::now() < deadline,
            "collection {collection} never reached {expected} docs; last response: {:?}",
            response.data
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(200))
            .await;
    }
}

async fn wait_for_user_age(node: &Node, expected: i64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let response = node.execute("query { User { _docID age } }").await;
        assert!(
            response.errors.is_empty(),
            "query returned errors: {:?}",
            response.errors
        );
        let replicated = response
            .data
            .as_ref()
            .and_then(|data| data.get("User"))
            .and_then(|value| value.as_array())
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("age"))
            .and_then(|value| value.as_i64())
            == Some(expected);
        if replicated {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "User age never reached {expected}; last response: {:?}",
            response.data
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(200))
            .await;
    }
}

const SESSION_TURN_SDL: &str = r#"
    type Conversation @branchable {
        sessionID: String @index(unique: true)
        latestRequestID: String @index
        status: String @index
        updatedAt: String
    }

    type Request @branchable {
        requestID: String @index(unique: true)
        sessionID: String @index
        content: String
        status: String @index
        lifecycleState: String @index
        createdAt: String
    }

    type Response @branchable {
        responseKey: String @index(unique: true)
        requestID: String @index
        sessionID: String @index
        content: String
        reasoning: String
        status: String @index
        progressSeq: Int
        materializedMessageSequence: Int
        completedAt: String
    }

    type Message @branchable {
        messageKey: String @index(unique: true)
        sessionID: String @index
        sequence: Int @index
        role: String
        content: String
    }

    type ToolCall @branchable {
        toolCallKey: String @index(unique: true)
        sessionID: String @index
        requestID: String @index
        messageSequence: Int
        toolName: String @index
        status: String
        result: String
        startedAt: String
        completedAt: String
    }

    type ToolResult @branchable {
        toolResultKey: String @index(unique: true)
        sessionID: String @index
        requestID: String @index
        toolName: String @index
        outputText: String
        createdAt: String
    }
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
struct TurnSnapshot {
    request_status: Option<String>,
    request_lifecycle_state: Option<String>,
    response_status: Option<String>,
    response_progress_seq: Option<i64>,
    materialized_message_sequence: Option<i64>,
    response_content_len: usize,
    response_reasoning_len: usize,
    message_count: usize,
    tool_call_count: usize,
    completed_tool_call_count: usize,
    tool_result_count: usize,
    latest_request_id: Option<String>,
    conversation_status: Option<String>,
}

fn json_string_literal(value: &str) -> String {
    serde_json::to_string(value).expect("serialize GraphQL string literal")
}

fn extract_created_doc_id(response: &QueryResponse, field_name: &str) -> String {
    response
        .data
        .as_ref()
        .and_then(|data| data.get(field_name))
        .and_then(|value| value.as_array())
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("_docID"))
        .and_then(|value| value.as_str())
        .expect("mutation response missing _docID")
        .to_string()
}

fn build_turn_chunk(chunk_index: usize) -> String {
    format!(
        "chunk-{chunk_index:03}: {}\n",
        "The desktop mirrors the remote agent over replicated branchable documents and the follow-up turn keeps rewriting the same response doc while tool state accumulates. "
            .repeat(2 + (chunk_index % 3))
    )
}

fn build_tool_result_payload(tool_index: usize) -> String {
    format!(
        "tool-output-{tool_index:03}: {}\n{}\n{}",
        "The document model stores tool outputs in replicated rows so the subscriber can reconstruct state without an HTTP fallback."
            .repeat(4),
        "This payload is intentionally chunky to stress pushlog delivery while the response document is still receiving cumulative content rewrites."
            .repeat(4),
        "The follow-up turn intentionally creates more tool traffic than the first turn so the receiver has to absorb branchable rewrites and sideband documents together."
            .repeat(4),
    )
}

fn synthetic_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after unix epoch");
    format!(
        "{}.{:09}Z",
        since_epoch.as_secs(),
        since_epoch.subsec_nanos()
    )
}

async fn install_one_way_replicator(sender: &Node, receiver: &Node, collections: &[&str]) {
    let sender_addr = wait_for_listen_addr(sender).await;
    let receiver_addr = wait_for_listen_addr(receiver).await;
    let sender_p2p = sender.p2p().expect("sender p2p");
    let receiver_p2p = receiver.p2p().expect("receiver p2p");

    sender_p2p
        .connect_peer(&receiver_addr)
        .await
        .expect("connect sender -> receiver");
    wait_for_connected_peer(sender).await;
    wait_for_connected_peer(receiver).await;

    let collection_names = collections
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
    sender_p2p
        .add_collections(collection_names.clone())
        .await
        .expect("add collections to sender p2p");
    receiver_p2p
        .add_collections(collection_names.clone())
        .await
        .expect("add collections to receiver p2p");
    receiver_p2p
        .add_replicator(
            collection_names.clone(),
            Some(&sender_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("authorize sender as receiver-side replicator");
    sender_p2p
        .add_replicator(
            collection_names,
            Some(&receiver_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("set sender -> receiver replicator");
}

const AGENT_SCHEMA: &str = "type AgentDoc { agent_did: String @immutable  body: String }";

async fn install_filtered_one_way_replicator(
    sender: &Node,
    receiver: &Node,
    collections: &[&str],
    filters: defra_p2p_adapter::ReplicationFilters,
) {
    let sender_addr = wait_for_listen_addr(sender).await;
    let receiver_addr = wait_for_listen_addr(receiver).await;
    let sender_p2p = sender.p2p().expect("sender p2p");
    let receiver_p2p = receiver.p2p().expect("receiver p2p");

    sender_p2p
        .connect_peer(&receiver_addr)
        .await
        .expect("connect sender -> receiver");
    wait_for_connected_peer(sender).await;
    wait_for_connected_peer(receiver).await;

    let collection_names = collections
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
    sender_p2p
        .add_collections(collection_names.clone())
        .await
        .expect("add collections to sender p2p");
    // Keep the receiver off the collection-wide gossip topic. A filtered
    // replicator is selective on the directed PushLog path, not an access
    // boundary for peers that separately subscribe to every collection head.
    // Subscribing here would make the test observe the unfiltered gossip path
    // instead of the behavior its name and assertions are intended to cover.
    receiver_p2p
        .add_replicator(
            collection_names.clone(),
            Some(&sender_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("authorize sender as receiver-side replicator");
    sender_p2p
        .add_replicator(
            collection_names,
            Some(&receiver_addr),
            filters,
            Vec::new(),
            None,
        )
        .await
        .expect("set sender -> receiver filtered replicator");
}

async fn query_agent_doc_dids(node: &Node) -> Vec<String> {
    let response = node.execute("query { AgentDoc { agent_did } }").await;
    assert!(
        response.errors.is_empty(),
        "AgentDoc query returned errors: {:?}",
        response.errors
    );
    response
        .data
        .as_ref()
        .and_then(|data| data.get("AgentDoc"))
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row.get("agent_did")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn wait_for_agent_doc_dids(node: &Node, expected_dids: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let present = query_agent_doc_dids(node).await;
        if expected_dids
            .iter()
            .all(|did| present.contains(&did.to_string()))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "receiver never got expected dids {:?}; last seen: {:?}",
            expected_dids,
            present
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(200))
            .await;
    }
}

fn agent_did_in_filter(dids: &[&str]) -> defra_p2p_adapter::ReplicationFilters {
    let conds = serde_json::json!({"agent_did": {"_in": dids}});
    let conditions = conds
        .as_object()
        .expect("conditions must be an object")
        .clone();
    let mut filters = defra_p2p_adapter::ReplicationFilters::new();
    filters.insert(
        "AgentDoc".to_string(),
        defra_p2p_adapter::ReplicationFilter::predicate(conditions),
    );
    filters
}

async fn fetch_turn_snapshot(
    node: &Node,
    session_id: &str,
    request_id: &str,
) -> Option<TurnSnapshot> {
    let response = node
        .execute(&format!(
            r#"query {{
                Conversation(
                    filter: {{ sessionID: {{ _eq: {session_id} }} }},
                    limit: 1
                ) {{
                    latestRequestID
                    status
                }}
                Request(
                    filter: {{ requestID: {{ _eq: {request_id} }} }},
                    limit: 1
                ) {{
                    status
                    lifecycleState
                }}
                Response(
                    filter: {{ requestID: {{ _eq: {request_id} }} }},
                    limit: 1
                ) {{
                    status
                    progressSeq
                    materializedMessageSequence
                    content
                    reasoning
                }}
                Message(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                }}
                ToolCall(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    status
                    completedAt
                }}
                ToolResult(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                }}
            }}"#,
            session_id = json_string_literal(session_id),
            request_id = json_string_literal(request_id),
        ))
        .await;
    assert!(
        response.errors.is_empty(),
        "turn snapshot query returned errors: {:?}",
        response.errors
    );

    let data = response.data.as_ref()?;
    let conversation = data
        .get("Conversation")
        .and_then(|rows| rows.as_array())
        .and_then(|rows| rows.first())?;
    let request = data
        .get("Request")
        .and_then(|rows| rows.as_array())
        .and_then(|rows| rows.first())?;
    let response_row = data
        .get("Response")
        .and_then(|rows| rows.as_array())
        .and_then(|rows| rows.first())?;
    let messages = data
        .get("Message")
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_calls = data
        .get("ToolCall")
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_results = data
        .get("ToolResult")
        .and_then(|rows| rows.as_array())
        .cloned()
        .unwrap_or_default();

    let completed_tool_call_count = tool_calls
        .iter()
        .filter(|row| {
            row.get("completedAt")
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty())
                || row
                    .get("status")
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| value == "completed")
        })
        .count();

    Some(TurnSnapshot {
        request_status: request
            .get("status")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        request_lifecycle_state: request
            .get("lifecycleState")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        response_status: response_row
            .get("status")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        response_progress_seq: response_row
            .get("progressSeq")
            .and_then(|value| value.as_i64()),
        materialized_message_sequence: response_row
            .get("materializedMessageSequence")
            .and_then(|value| value.as_i64()),
        response_content_len: response_row
            .get("content")
            .and_then(|value| value.as_str())
            .map(str::len)
            .unwrap_or(0),
        response_reasoning_len: response_row
            .get("reasoning")
            .and_then(|value| value.as_str())
            .map(str::len)
            .unwrap_or(0),
        message_count: messages.len(),
        tool_call_count: tool_calls.len(),
        completed_tool_call_count,
        tool_result_count: tool_results.len(),
        latest_request_id: conversation
            .get("latestRequestID")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        conversation_status: conversation
            .get("status")
            .and_then(|value| value.as_str())
            .map(str::to_string),
    })
}

async fn wait_for_turn_snapshot(
    node: &Node,
    session_id: &str,
    request_id: &str,
    expected: &TurnSnapshot,
    timeout: Duration,
) -> Option<TurnSnapshot> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(current) = fetch_turn_snapshot(node, session_id, request_id).await {
            if current == *expected {
                return Some(current);
            }
            if Instant::now() >= deadline {
                return Some(current);
            }
        } else if Instant::now() >= deadline {
            return None;
        }

        edge::testing::edge()
            .sleep(Duration::from_millis(200))
            .await;
    }
}

async fn fetch_turn_diagnostics(
    node: &Node,
    session_id: &str,
    request_id: &str,
) -> serde_json::Value {
    let response = node
        .execute(&format!(
            r#"query {{
                Conversation(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                    sessionID
                    latestRequestID
                    status
                }}
                Request {{
                    _docID
                    requestID
                    sessionID
                    status
                    lifecycleState
                }}
                RequestBySession: Request(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                    requestID
                    sessionID
                    status
                    lifecycleState
                }}
                RequestByID: Request(filter: {{ requestID: {{ _eq: {request_id} }} }}) {{
                    _docID
                    requestID
                    sessionID
                    status
                    lifecycleState
                }}
                Response {{
                    _docID
                    responseKey
                    requestID
                    sessionID
                    status
                    progressSeq
                    materializedMessageSequence
                    content
                    reasoning
                }}
                ResponseByRequest: Response(filter: {{ requestID: {{ _eq: {request_id} }} }}) {{
                    _docID
                    responseKey
                    requestID
                    sessionID
                    status
                    progressSeq
                    materializedMessageSequence
                    content
                    reasoning
                }}
                Message {{
                    _docID
                    messageKey
                    sessionID
                    sequence
                    role
                    content
                }}
                MessageBySession: Message(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                    messageKey
                    sessionID
                    sequence
                    role
                    content
                }}
                ToolCall {{
                    _docID
                    toolCallKey
                    sessionID
                    requestID
                    messageSequence
                    toolName
                    status
                    completedAt
                }}
                ToolCallBySession: ToolCall(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                    toolCallKey
                    sessionID
                    requestID
                    messageSequence
                    toolName
                    status
                    completedAt
                }}
                ToolResult {{
                    _docID
                    toolResultKey
                    sessionID
                    requestID
                    toolName
                }}
                ToolResultBySession: ToolResult(filter: {{ sessionID: {{ _eq: {session_id} }} }}) {{
                    _docID
                    toolResultKey
                    sessionID
                    requestID
                    toolName
                }}
            }}"#,
            session_id = json_string_literal(session_id),
            request_id = json_string_literal(request_id),
        ))
        .await;
    assert!(
        response.errors.is_empty(),
        "turn diagnostics query returned errors: {:?}",
        response.errors
    );

    fn summarize_rows(
        data: &serde_json::Map<String, serde_json::Value>,
        field: &str,
        id_field: &str,
        extra_fields: &[&str],
    ) -> serde_json::Value {
        let rows = data
            .get(field)
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        serde_json::json!({
            "count": rows.len(),
            "rows": rows.into_iter().map(|row| {
                let mut summary = serde_json::Map::new();
                if let Some(value) = row.get("_docID") {
                    summary.insert("_docID".to_string(), value.clone());
                }
                if let Some(value) = row.get(id_field) {
                    summary.insert(id_field.to_string(), value.clone());
                }
                for field_name in extra_fields {
                    if let Some(value) = row.get(*field_name) {
                        if (*field_name == "content" || *field_name == "reasoning")
                            && value.is_string()
                        {
                            summary.insert(
                                format!("{field_name}Len"),
                                serde_json::json!(value.as_str().map(str::len).unwrap_or(0)),
                            );
                        } else {
                            summary.insert((*field_name).to_string(), value.clone());
                        }
                    }
                }
                serde_json::Value::Object(summary)
            }).collect::<Vec<_>>()
        })
    }

    let data = response
        .data
        .as_ref()
        .and_then(|value| value.as_object())
        .cloned()
        .unwrap_or_default();

    serde_json::json!({
        "ConversationBySession": summarize_rows(&data, "Conversation", "sessionID", &["latestRequestID", "status"]),
        "RequestAll": summarize_rows(&data, "Request", "requestID", &["sessionID", "status", "lifecycleState"]),
        "RequestBySession": summarize_rows(&data, "RequestBySession", "requestID", &["sessionID", "status", "lifecycleState"]),
        "RequestByID": summarize_rows(&data, "RequestByID", "requestID", &["sessionID", "status", "lifecycleState"]),
        "ResponseAll": summarize_rows(&data, "Response", "responseKey", &["requestID", "sessionID", "status", "progressSeq", "materializedMessageSequence", "content", "reasoning"]),
        "ResponseByRequest": summarize_rows(&data, "ResponseByRequest", "responseKey", &["requestID", "sessionID", "status", "progressSeq", "materializedMessageSequence", "content", "reasoning"]),
        "MessageAll": summarize_rows(&data, "Message", "messageKey", &["sessionID", "sequence", "role", "content"]),
        "MessageBySession": summarize_rows(&data, "MessageBySession", "messageKey", &["sessionID", "sequence", "role", "content"]),
        "ToolCallAll": summarize_rows(&data, "ToolCall", "toolCallKey", &["sessionID", "requestID", "messageSequence", "toolName", "status", "completedAt"]),
        "ToolCallBySession": summarize_rows(&data, "ToolCallBySession", "toolCallKey", &["sessionID", "requestID", "messageSequence", "toolName", "status", "completedAt"]),
        "ToolResultAll": summarize_rows(&data, "ToolResult", "toolResultKey", &["sessionID", "requestID", "toolName"]),
        "ToolResultBySession": summarize_rows(&data, "ToolResultBySession", "toolResultKey", &["sessionID", "requestID", "toolName"]),
    })
}

struct TurnSpec<'a> {
    session_id: &'a str,
    request_id: &'a str,
    prompt: &'a str,
    user_sequence: usize,
    assistant_sequence: usize,
    chunk_count: usize,
    tool_call_every: usize,
}

async fn create_turn(node: &Node, spec: TurnSpec<'_>) {
    let TurnSpec {
        session_id,
        request_id,
        prompt,
        user_sequence,
        assistant_sequence,
        chunk_count,
        tool_call_every,
    } = spec;

    let now = synthetic_timestamp();
    let upsert_conversation = node
        .execute(&format!(
            r#"mutation {{
                upsert_Conversation(
                    filter: {{ sessionID: {{ _eq: {session_id} }} }},
                    add: {{
                        sessionID: {session_id},
                        latestRequestID: {request_id},
                        status: "active",
                        updatedAt: {updated_at}
                    }},
                    update: {{
                        latestRequestID: {request_id},
                        status: "active",
                        updatedAt: {updated_at}
                    }}
                ) {{ _docID }}
            }}"#,
            session_id = json_string_literal(session_id),
            request_id = json_string_literal(request_id),
            updated_at = json_string_literal(&now),
        ))
        .await;
    assert!(
        upsert_conversation.errors.is_empty(),
        "conversation upsert returned errors: {:?}",
        upsert_conversation.errors
    );

    let request_response = node
        .execute(&format!(
            r#"mutation {{
                add_Request(input: {{
                    requestID: {request_id},
                    sessionID: {session_id},
                    content: {content},
                    status: "processing",
                    lifecycleState: "processing",
                    createdAt: {created_at}
                }}) {{ _docID }}
            }}"#,
            request_id = json_string_literal(request_id),
            session_id = json_string_literal(session_id),
            content = json_string_literal(prompt),
            created_at = json_string_literal(&now),
        ))
        .await;
    assert!(
        request_response.errors.is_empty(),
        "request add returned errors: {:?}",
        request_response.errors
    );

    let user_message = node
        .execute(&format!(
            r#"mutation {{
                add_Message(input: {{
                    messageKey: {message_key},
                    sessionID: {session_id},
                    sequence: {sequence},
                    role: "user",
                    content: {content}
                }}) {{ _docID }}
            }}"#,
            message_key = json_string_literal(&format!("{session_id}:{user_sequence}")),
            session_id = json_string_literal(session_id),
            sequence = user_sequence,
            content = json_string_literal(prompt),
        ))
        .await;
    assert!(
        user_message.errors.is_empty(),
        "user message add returned errors: {:?}",
        user_message.errors
    );

    let response_doc = node
        .execute(&format!(
            r#"mutation {{
                add_Response(input: {{
                    responseKey: {response_key},
                    requestID: {request_id},
                    sessionID: {session_id},
                    content: "",
                    reasoning: "",
                    status: "streaming",
                    progressSeq: 0,
                    materializedMessageSequence: null,
                    completedAt: ""
                }}) {{ _docID }}
            }}"#,
            response_key = json_string_literal(request_id),
            request_id = json_string_literal(request_id),
            session_id = json_string_literal(session_id),
        ))
        .await;
    assert!(
        response_doc.errors.is_empty(),
        "response add returned errors: {:?}",
        response_doc.errors
    );
    let response_doc_id = extract_created_doc_id(&response_doc, "add_Response");

    let mut content = String::new();
    let mut reasoning = String::new();
    let mut progress_seq = 0;

    for chunk_index in 0..chunk_count {
        content.push_str(&build_turn_chunk(chunk_index));
        let content_update = node
            .execute(&format!(
                r#"mutation {{
                    update_Response(
                        filter: {{ _docID: {{ _eq: {doc_id} }} }},
                        input: {{
                            content: {content}
                        }}
                    ) {{ _docID }}
                }}"#,
                doc_id = json_string_literal(&response_doc_id),
                content = json_string_literal(&content),
            ))
            .await;
        assert!(
            content_update.errors.is_empty(),
            "content update at chunk {chunk_index} returned errors: {:?}",
            content_update.errors
        );

        if chunk_index % 8 == 0 {
            reasoning.push_str(&format!(
                "reason-{chunk_index:03}: {}\n",
                "following the branchable response head and transcript materialization.".repeat(2)
            ));
            let reasoning_update = node
                .execute(&format!(
                    r#"mutation {{
                        update_Response(
                            filter: {{ _docID: {{ _eq: {doc_id} }} }},
                            input: {{
                                reasoning: {reasoning}
                            }}
                        ) {{ _docID }}
                    }}"#,
                    doc_id = json_string_literal(&response_doc_id),
                    reasoning = json_string_literal(&reasoning),
                ))
                .await;
            assert!(
                reasoning_update.errors.is_empty(),
                "reasoning update at chunk {chunk_index} returned errors: {:?}",
                reasoning_update.errors
            );

            progress_seq += 1;
            let progress_update = node
                .execute(&format!(
                    r#"mutation {{
                        update_Response(
                            filter: {{ _docID: {{ _eq: {doc_id} }} }},
                            input: {{
                                progressSeq: {progress_seq}
                            }}
                        ) {{ _docID }}
                    }}"#,
                    doc_id = json_string_literal(&response_doc_id),
                    progress_seq = progress_seq,
                ))
                .await;
            assert!(
                progress_update.errors.is_empty(),
                "progress update at chunk {chunk_index} returned errors: {:?}",
                progress_update.errors
            );
        }

        if chunk_index % tool_call_every == 0 {
            let tool_index = chunk_index / tool_call_every;
            let tool_call_key = format!("{request_id}:tool-call-{tool_index:03}");
            let tool_call_upsert = node
                .execute(&format!(
                    r#"mutation {{
                        upsert_ToolCall(
                            filter: {{ toolCallKey: {{ _eq: {tool_call_key} }} }},
                            add: {{
                                toolCallKey: {tool_call_key},
                                sessionID: {session_id},
                                requestID: {request_id},
                                messageSequence: {assistant_sequence},
                                toolName: "read_file",
                                status: "called",
                                result: "",
                                startedAt: {started_at},
                                completedAt: ""
                            }},
                            update: {{
                                status: "called"
                            }}
                        ) {{ _docID }}
                    }}"#,
                    tool_call_key = json_string_literal(&tool_call_key),
                    session_id = json_string_literal(session_id),
                    request_id = json_string_literal(request_id),
                    assistant_sequence = assistant_sequence,
                    started_at = json_string_literal(&synthetic_timestamp()),
                ))
                .await;
            assert!(
                tool_call_upsert.errors.is_empty(),
                "tool call upsert at chunk {chunk_index} returned errors: {:?}",
                tool_call_upsert.errors
            );

            let tool_call_complete = node
                .execute(&format!(
                    r#"mutation {{
                        update_ToolCall(
                            filter: {{ toolCallKey: {{ _eq: {tool_call_key} }} }},
                            input: {{
                                result: {result},
                                status: "completed",
                                completedAt: {completed_at}
                            }}
                        ) {{ _docID }}
                    }}"#,
                    tool_call_key = json_string_literal(&tool_call_key),
                    result = json_string_literal(&format!(
                        "tool-result-{tool_index:03}: replicated over the same session follow-up turn"
                    )),
                    completed_at = json_string_literal(&synthetic_timestamp()),
                ))
                .await;
            assert!(
                tool_call_complete.errors.is_empty(),
                "tool call completion at chunk {chunk_index} returned errors: {:?}",
                tool_call_complete.errors
            );

            let tool_result_add = node
                .execute(&format!(
                    r#"mutation {{
                        add_ToolResult(input: {{
                            toolResultKey: {tool_result_key},
                            sessionID: {session_id},
                            requestID: {request_id},
                            toolName: "read_file",
                            outputText: {output_text},
                            createdAt: {created_at}
                        }}) {{ _docID }}
                    }}"#,
                    tool_result_key =
                        json_string_literal(&format!("{request_id}:tool-result-{tool_index:03}")),
                    session_id = json_string_literal(session_id),
                    request_id = json_string_literal(request_id),
                    output_text = json_string_literal(&build_tool_result_payload(tool_index)),
                    created_at = json_string_literal(&synthetic_timestamp()),
                ))
                .await;
            assert!(
                tool_result_add.errors.is_empty(),
                "tool result add at chunk {chunk_index} returned errors: {:?}",
                tool_result_add.errors
            );
        }

        edge::testing::edge().sleep(Duration::from_millis(5)).await;
    }

    let finalize_response = node
        .execute(&format!(
            r#"mutation {{
                update_Response(
                    filter: {{ _docID: {{ _eq: {doc_id} }} }},
                    input: {{
                        content: {content},
                        reasoning: {reasoning},
                        status: "complete",
                        completedAt: {completed_at}
                    }}
                ) {{ _docID }}
            }}"#,
            doc_id = json_string_literal(&response_doc_id),
            content = json_string_literal(&content),
            reasoning = json_string_literal(&reasoning),
            completed_at = json_string_literal(&synthetic_timestamp()),
        ))
        .await;
    assert!(
        finalize_response.errors.is_empty(),
        "response finalize returned errors: {:?}",
        finalize_response.errors
    );

    let finalize_request = node
        .execute(&format!(
            r#"mutation {{
                update_Request(
                    filter: {{ requestID: {{ _eq: {request_id} }} }},
                    input: {{
                        status: "completed",
                        lifecycleState: "completed"
                    }}
                ) {{ _docID }}
            }}"#,
            request_id = json_string_literal(request_id),
        ))
        .await;
    assert!(
        finalize_request.errors.is_empty(),
        "request finalize returned errors: {:?}",
        finalize_request.errors
    );

    let assistant_message = node
        .execute(&format!(
            r#"mutation {{
                add_Message(input: {{
                    messageKey: {message_key},
                    sessionID: {session_id},
                    sequence: {sequence},
                    role: "assistant",
                    content: {content}
                }}) {{ _docID }}
            }}"#,
            message_key = json_string_literal(&format!("{session_id}:{assistant_sequence}")),
            session_id = json_string_literal(session_id),
            sequence = assistant_sequence,
            content = json_string_literal(&content),
        ))
        .await;
    assert!(
        assistant_message.errors.is_empty(),
        "assistant message add returned errors: {:?}",
        assistant_message.errors
    );

    let materialize_response = node
        .execute(&format!(
            r#"mutation {{
                update_Response(
                    filter: {{ _docID: {{ _eq: {doc_id} }} }},
                    input: {{
                        materializedMessageSequence: {assistant_sequence}
                    }}
                ) {{ _docID }}
            }}"#,
            doc_id = json_string_literal(&response_doc_id),
            assistant_sequence = assistant_sequence,
        ))
        .await;
    assert!(
        materialize_response.errors.is_empty(),
        "response materialization update returned errors: {:?}",
        materialize_response.errors
    );

    let complete_conversation = node
        .execute(&format!(
            r#"mutation {{
                update_Conversation(
                    filter: {{ sessionID: {{ _eq: {session_id} }} }},
                    input: {{
                        latestRequestID: {request_id},
                        status: "completed",
                        updatedAt: {updated_at}
                    }}
                ) {{ _docID }}
            }}"#,
            session_id = json_string_literal(session_id),
            request_id = json_string_literal(request_id),
            updated_at = json_string_literal(&synthetic_timestamp()),
        ))
        .await;
    assert!(
        complete_conversation.errors.is_empty(),
        "conversation completion returned errors: {:?}",
        complete_conversation.errors
    );
}

#[test]
fn live_replicator_pushes_post_config_writes() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let node0 = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .expect("build node0");
            let node1 = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .expect("build node1");

            node0
                .add_collection("type User { name: String age: Int }")
                .await
                .expect("schema on node0");
            node1
                .add_collection("type User { name: String age: Int }")
                .await
                .expect("schema on node1");

            let addr0 = wait_for_listen_addr(&node0).await;
            let addr1 = wait_for_listen_addr(&node1).await;

            let p2p0 = node0.p2p().expect("node0 p2p");
            let p2p1 = node1.p2p().expect("node1 p2p");

            p2p0.connect_peer(&addr1)
                .await
                .expect("connect node0 -> node1");
            wait_for_connected_peer(&node0).await;
            wait_for_connected_peer(&node1).await;

            p2p0.add_collections(vec!["User".to_string()])
                .await
                .expect("subscribe node0 User");
            p2p1.add_collections(vec!["User".to_string()])
                .await
                .expect("subscribe node1 User");

            p2p1.add_replicator(
                vec!["User".to_string()],
                Some(&addr0),
                Default::default(),
                Vec::new(),
                None,
            )
            .await
            .expect("authorize node0 on node1");
            p2p0.add_replicator(
                vec!["User".to_string()],
                Some(&addr1),
                Default::default(),
                Vec::new(),
                None,
            )
            .await
            .expect("set replicator node0 -> node1");

            let response = node0
                .execute(
                    r#"mutation { add_User(input: {name: "Alice", age: 30}) { _docID name age } }"#,
                )
                .await;
            assert!(
                response.errors.is_empty(),
                "mutation returned errors: {:?}",
                response.errors
            );

            wait_for_collection_len(&node1, "User", 1).await;

            node0.shutdown().await.unwrap();
            node1.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
fn p2p_document_subscriptions_survive_restart_and_delete() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let data_path = unique_data_path("p2p-doc-subscriptions");
            let secret_key_path = data_path.join("p2p.key");

            let doc_id = {
                let node =
                    build_persistent_p2p_node(data_path.clone(), secret_key_path.clone()).await;

                node.add_collection("type Note { text: String }")
                    .await
                    .expect("add schema");
                let response = node
                    .execute(r#"mutation { add_Note(input: {text: "persist me"}) { _docID } }"#)
                    .await;
                assert!(
                    response.errors.is_empty(),
                    "mutation returned errors: {:?}",
                    response.errors
                );
                let doc_id = extract_created_doc_id(&response, "add_Note");

                node.p2p()
                    .expect("p2p")
                    .add_documents(vec![defra_p2p_adapter::P2pDocumentRequest {
                        collection: String::new(),
                        doc_id: doc_id.clone(),
                    }])
                    .await
                    .expect("add document subscription");
                let docs = node
                    .p2p()
                    .expect("p2p")
                    .get_documents()
                    .await
                    .expect("list document subscriptions");
                assert!(docs.iter().any(|doc| doc.doc_id == doc_id));

                node.shutdown().await.unwrap();
                doc_id
            };

            {
                let node =
                    build_persistent_p2p_node(data_path.clone(), secret_key_path.clone()).await;

                let docs = node
                    .p2p()
                    .expect("p2p")
                    .get_documents()
                    .await
                    .expect("list restored document subscriptions");
                assert!(
                    docs.iter().any(|doc| doc.doc_id == doc_id),
                    "persisted document subscription was not restored"
                );

                node.p2p()
                    .expect("p2p")
                    .remove_documents(vec![defra_p2p_adapter::P2pDocumentRequest {
                        collection: String::new(),
                        doc_id: doc_id.clone(),
                    }])
                    .await
                    .expect("remove document subscription");
                let docs = node
                    .p2p()
                    .expect("p2p")
                    .get_documents()
                    .await
                    .expect("list document subscriptions after remove");
                assert!(!docs.iter().any(|doc| doc.doc_id == doc_id));

                node.shutdown().await.unwrap();
            }

            {
                let node = build_persistent_p2p_node(data_path.clone(), secret_key_path).await;

                let docs = node
                    .p2p()
                    .expect("p2p")
                    .get_documents()
                    .await
                    .expect("list document subscriptions after restart");
                assert!(
                    !docs.iter().any(|doc| doc.doc_id == doc_id),
                    "removed document subscription was restored after restart"
                );

                node.shutdown().await.unwrap();
            }

            let _ = std::fs::remove_dir_all(data_path);
        })
        .unwrap()
}

#[test]
fn p2p_replicator_survives_embedded_restart() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let data_path0 = unique_data_path("p2p-replicator-node0");
            let data_path1 = unique_data_path("p2p-replicator-node1");
            let secret_key_path0 = data_path0.join("p2p.key");
            let secret_key_path1 = data_path1.join("p2p.key");

            let doc_id = {
                let node0 =
                    build_persistent_p2p_node(data_path0.clone(), secret_key_path0.clone()).await;
                let node1 =
                    build_persistent_p2p_node(data_path1.clone(), secret_key_path1.clone()).await;

                node0
                    .add_collection("type User { name: String age: Int }")
                    .await
                    .expect("schema on node0");
                node1
                    .add_collection("type User { name: String age: Int }")
                    .await
                    .expect("schema on node1");

                install_one_way_replicator(&node0, &node1, &["User"]).await;

                let response = node0
            .execute(
                r#"mutation { add_User(input: {name: "Persisted", age: 30}) { _docID name age } }"#,
            )
            .await;
                assert!(
                    response.errors.is_empty(),
                    "mutation returned errors: {:?}",
                    response.errors
                );
                let doc_id = extract_created_doc_id(&response, "add_User");

                wait_for_collection_len(&node1, "User", 1).await;

                node0.shutdown().await.unwrap();
                node1.shutdown().await.unwrap();
                doc_id
            };

            {
                let node0 = build_persistent_p2p_node(data_path0.clone(), secret_key_path0).await;
                let node1 = build_persistent_p2p_node(data_path1.clone(), secret_key_path1).await;

                let addr1 = wait_for_listen_addr(&node1).await;
                node0
                    .p2p()
                    .expect("node0 p2p")
                    .connect_peer(&addr1)
                    .await
                    .expect("reconnect node0 -> node1");
                wait_for_connected_peer(&node0).await;
                wait_for_connected_peer(&node1).await;

                let response = node0
            .execute(&format!(
                r#"mutation {{ update_User(docID: "{}", input: {{age: 42}}) {{ _docID age }} }}"#,
                doc_id
            ))
            .await;
                assert!(
                    response.errors.is_empty(),
                    "update returned errors: {:?}",
                    response.errors
                );

                wait_for_user_age(&node1, 42).await;

                node0.shutdown().await.unwrap();
                node1.shutdown().await.unwrap();
            }

            let _ = std::fs::remove_dir_all(data_path0);
            let _ = std::fs::remove_dir_all(data_path1);
        })
        .unwrap()
}

#[test]
fn filtered_p2p_replicator_metadata_survives_embedded_restart() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let data_path0 = unique_data_path("filtered-p2p-replicator-node0");
    let data_path1 = unique_data_path("filtered-p2p-replicator-node1");
    let secret_key_path0 = data_path0.join("p2p.key");
    let secret_key_path1 = data_path1.join("p2p.key");

    let expected = {
        let node0 = build_persistent_p2p_node(data_path0.clone(), secret_key_path0.clone()).await;
        let node1 = build_persistent_p2p_node(data_path1.clone(), secret_key_path1.clone()).await;

        node0
            .add_collection(AGENT_SCHEMA)
            .await
            .expect("schema on node0");
        node1
            .add_collection(AGENT_SCHEMA)
            .await
            .expect("schema on node1");

        install_filtered_one_way_replicator(
            &node0,
            &node1,
            &["AgentDoc"],
            agent_did_in_filter(&["did:key:phone"]),
        )
        .await;
        let replicators = node0
            .p2p()
            .expect("node0 p2p")
            .get_replicators()
            .await
            .expect("list replicators before restart");
        let expected = replicators
            .into_iter()
            .find(|replicator| !replicator.filters.is_empty())
            .expect("filtered replicator before restart");

        node0.shutdown().await.unwrap();
        node1.shutdown().await.unwrap();
        expected
    };

    {
        let node0 = build_persistent_p2p_node(data_path0.clone(), secret_key_path0).await;
        let node1 = build_persistent_p2p_node(data_path1.clone(), secret_key_path1).await;
        let restored = node0
            .p2p()
            .expect("node0 p2p")
            .get_replicators()
            .await
            .expect("list replicators after restart")
            .into_iter()
            .find(|replicator| replicator.id == expected.id)
            .expect("replicator restored into live registry");

        assert_eq!(restored.collections, expected.collections);
        assert_eq!(restored.addresses, expected.addresses);
        assert_eq!(
            restored.filters, expected.filters,
            "startup must preserve filters so an idempotent add does not trigger full replay"
        );

        install_filtered_one_way_replicator(
            &node0,
            &node1,
            &["AgentDoc"],
            agent_did_in_filter(&["did:key:phone"]),
        )
        .await;

        for (agent_did, body) in [
            ("did:key:phone", "allowed after restart"),
            ("did:key:other", "denied after restart"),
        ] {
            let response = node0
                .execute(&format!(
                    r#"mutation {{ add_AgentDoc(input: {{agent_did: "{agent_did}", body: "{body}"}}) {{ _docID }} }}"#
                ))
                .await;
            assert!(
                response.errors.is_empty(),
                "add_AgentDoc({agent_did}) returned errors: {:?}",
                response.errors
            );
        }

        wait_for_agent_doc_dids(&node1, &["did:key:phone"]).await;
        edge::testing::edge().sleep(Duration::from_secs(2)).await;
        let present = query_agent_doc_dids(&node1).await;
        assert_eq!(
            present,
            vec!["did:key:phone"],
            "restored filter must still govern live replication after idempotent re-add"
        );

        node0.shutdown().await.unwrap();
        node1.shutdown().await.unwrap();
    }

    let _ = std::fs::remove_dir_all(data_path0);
    let _ = std::fs::remove_dir_all(data_path1);
})
    .unwrap()
}

#[test]
#[ignore = "stress test for same-session follow-up replication under desktop-like load"]
fn live_replicator_same_session_followup_turn_converges() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let node0 = Node::builder()
        .with_pinc(desktop_like_streaming_p2p_config())
        .build()
        .await
        .expect("build node0");
    let node1 = Node::builder()
        .with_pinc(desktop_like_streaming_p2p_config())
        .build()
        .await
        .expect("build node1");

    node0
        .add_collection(SESSION_TURN_SDL)
        .await
        .expect("schema on node0");
    node1
        .add_collection(SESSION_TURN_SDL)
        .await
        .expect("schema on node1");

    install_one_way_replicator(
        &node0,
        &node1,
        &[
            "Conversation",
            "Request",
            "Response",
            "Message",
            "ToolCall",
            "ToolResult",
        ],
    )
    .await;

    let session_id = "sess-followup";
    create_turn(
        &node0,
        TurnSpec {
            session_id,
            request_id: "req-1",
            prompt: "Hey amy can you tell me about the p2p communcation between the agent and the desktop in this app and the docuemnt based request model?",
            user_sequence: 1,
            assistant_sequence: 2,
            chunk_count: 64,
            tool_call_every: 3,
        },
    )
    .await;

    let first_expected = fetch_turn_snapshot(&node0, session_id, "req-1")
        .await
        .expect("sender snapshot for first turn should exist");
    let first_receiver = wait_for_turn_snapshot(
        &node1,
        session_id,
        "req-1",
        &first_expected,
        Duration::from_secs(60),
    )
    .await;
    if first_receiver != Some(first_expected.clone()) {
        let sender_diag = fetch_turn_diagnostics(&node0, session_id, "req-1").await;
        let receiver_diag = fetch_turn_diagnostics(&node1, session_id, "req-1").await;
        node0.shutdown().await.unwrap();
        node1.shutdown().await.unwrap();
        panic!(
            "first turn never converged before follow-up: receiver={first_receiver:?} expected={first_expected:?} sender_diag={sender_diag:?} receiver_diag={receiver_diag:?}",
        );
    }

    create_turn(
        &node0,
        TurnSpec {
            session_id,
            request_id: "req-2",
            prompt: "Awesome breakdown, can you please tell me what you like about the architecture and point to files?",
            user_sequence: 3,
            assistant_sequence: 4,
            chunk_count: 128,
            tool_call_every: 2,
        },
    )
    .await;

    let second_expected = fetch_turn_snapshot(&node0, session_id, "req-2")
        .await
        .expect("sender snapshot for follow-up should exist");
    let receiver = wait_for_turn_snapshot(
        &node1,
        session_id,
        "req-2",
        &second_expected,
        Duration::from_secs(180),
    )
    .await;

    let expected_receiver = Some(second_expected.clone());
    let sender_diag = if receiver != expected_receiver {
        Some(fetch_turn_diagnostics(&node0, session_id, "req-2").await)
    } else {
        None
    };
    let receiver_diag = if receiver != expected_receiver {
        Some(fetch_turn_diagnostics(&node1, session_id, "req-2").await)
    } else {
        None
    };

    node0.shutdown().await.unwrap();
    node1.shutdown().await.unwrap();

    assert_eq!(
        receiver, expected_receiver,
        "same-session followup turn failed to converge without explicit sync nudge; receiver={receiver:?} expected={second_expected:?} sender_diag={sender_diag:?} receiver_diag={receiver_diag:?}",
    );
})
    .unwrap()
}

#[test]
fn live_replicator_filtered_push_respects_predicate() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let mut sender_config = test_p2p_config();
    sender_config.sync.replicator_retry_intervals = Some(vec![1, 2]);
    let sender = Node::builder()
        .with_pinc(sender_config)
        .build()
        .await
        .expect("build sender");
    let receiver = Node::builder()
        .with_pinc(test_p2p_config())
        .build()
        .await
        .expect("build receiver");

    sender
        .add_collection(AGENT_SCHEMA)
        .await
        .expect("schema on sender");
    receiver
        .add_collection(AGENT_SCHEMA)
        .await
        .expect("schema on receiver");

    install_filtered_one_way_replicator(
        &sender,
        &receiver,
        &["AgentDoc"],
        agent_did_in_filter(&["did:key:alice", "did:key:carol"]),
    )
    .await;

    for (agent_did, body) in [
        ("did:key:alice", "alice body"),
        ("did:key:bob", "bob body"),
        ("did:key:carol", "carol body"),
    ] {
        let response = sender
            .execute(&format!(
                r#"mutation {{ add_AgentDoc(input: {{agent_did: "{agent_did}", body: "{body}"}}) {{ _docID }} }}"#
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "add_AgentDoc({agent_did}) returned errors: {:?}",
            response.errors
        );
    }

    wait_for_agent_doc_dids(&receiver, &["did:key:alice", "did:key:carol"]).await;

    edge::testing::edge().sleep(Duration::from_secs(3)).await;

    let present = query_agent_doc_dids(&receiver).await;
    assert!(
        !present.contains(&"did:key:bob".to_string()),
        "bob's doc must NOT have replicated; receiver has: {present:?}"
    );
    assert_eq!(
        present.len(),
        2,
        "receiver must have exactly 2 docs; got: {present:?}"
    );

    sender.shutdown().await.unwrap();
    receiver.shutdown().await.unwrap();
})
    .unwrap()
}

#[test]
fn filtered_backfill_via_transport_pusher_respects_predicate() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let sender = Node::builder()
        .with_pinc(test_p2p_config())
        .build()
        .await
        .expect("build sender");
    let receiver = Node::builder()
        .with_pinc(test_p2p_config())
        .build()
        .await
        .expect("build receiver");

    sender
        .add_collection(AGENT_SCHEMA)
        .await
        .expect("schema on sender");
    receiver
        .add_collection(AGENT_SCHEMA)
        .await
        .expect("schema on receiver");

    for (agent_did, body) in [
        ("did:key:alice", "alice body"),
        ("did:key:bob", "bob body"),
        ("did:key:carol", "carol body"),
    ] {
        let response = sender
            .execute(&format!(
                r#"mutation {{ add_AgentDoc(input: {{agent_did: "{agent_did}", body: "{body}"}}) {{ _docID }} }}"#
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "pre-replicator add_AgentDoc({agent_did}) returned errors: {:?}",
            response.errors
        );
    }

    install_filtered_one_way_replicator(
        &sender,
        &receiver,
        &["AgentDoc"],
        agent_did_in_filter(&["did:key:alice", "did:key:carol"]),
    )
    .await;

    wait_for_agent_doc_dids(&receiver, &["did:key:alice", "did:key:carol"]).await;

    edge::testing::edge().sleep(Duration::from_secs(3)).await;

    let present = query_agent_doc_dids(&receiver).await;
    assert!(
        !present.contains(&"did:key:bob".to_string()),
        "bob's doc must NOT have backfilled; receiver has: {present:?}"
    );
    assert_eq!(
        present.len(),
        2,
        "receiver must have exactly 2 docs after backfill; got: {present:?}"
    );

    sender.shutdown().await.unwrap();
    receiver.shutdown().await.unwrap();
})
    .unwrap()
}

/// #1309: `shutdown()` must release the store before it returns.
///
/// The pending-DAG resync sweep (60s) and retry clock (2s) each held an
/// `Arc<SyncCoordinator>`, and through it the storage handle, because their
/// task handles were discarded at spawn. Shutdown could not reach them, so
/// reopening the same data path failed with the backend reporting the file
/// locked for up to a sweep interval. No retry and no sleep here on purpose:
/// a bounded-deadline reopen would pass either way and prove nothing.
#[test]
fn p2p_shutdown_releases_store_for_immediate_reopen() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let data_path = unique_data_path("p2p-shutdown-reopen");
            let secret_key_path = data_path.join("p2p.key");

            let node = build_persistent_p2p_node(data_path.clone(), secret_key_path.clone()).await;

            // The sweeps must be visible to the coordinator's task registry, which is
            // what shutdown drains. Before the fix they were spawned bare and appeared
            // in no accounting at all.
            let status = node
                .p2p()
                .expect("p2p")
                .sync_status()
                .await
                .expect("sync status");
            let retained = status["retained_background_tasks"]
                .as_u64()
                .expect("retained_background_tasks");
            let retry_markers = status["push_retry_markers"]
                .as_object()
                .expect("push_retry_markers");
            assert_eq!(retry_markers["document_markers"], 0);
            assert_eq!(retry_markers["collection_markers"], 0);
            assert!(
                retained >= 2,
                "the resync sweep and retry clock must be registered, got {retained}"
            );

            node.shutdown().await.unwrap();
            drop(node);

            let reopened = Node::builder()
                .data_path(data_path.clone())
                .with_pinc(persistent_p2p_config(secret_key_path))
                .build()
                .await;

            let reopened = match reopened {
                Ok(node) => node,
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&data_path);
                    panic!("reopen after shutdown must not race the pending-DAG sweeps: {error}");
                }
            };

            reopened.shutdown().await.unwrap();
            drop(reopened);
            let _ = std::fs::remove_dir_all(&data_path);
        })
        .unwrap()
}

/// A node must serve its branchable-collection heads to
/// `sync_branchable_collection`, the same way a CLI node does.
///
/// The write side is fenced elsewhere: SDL keeps `@branchable`, and every
/// mutation path records the collection head under the persisted short-id
/// prefix (`crates/entry-points/defra-node/tests/branchable_sdl.rs`,
/// `crates/database/db/tests/merge/collection_heads.rs`). This test pins the serving
/// side: a coordinator wired with a `NoOpHeadProvider` answers every
/// BranchableSync response (and DocSync head lookup) with zero heads, and a
/// late-joining peer can never pull the collection.
#[test]
fn branchable_sync_pulls_collection_from_embedded_peer() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let source = Node::builder()
        .with_pinc(test_p2p_config())
        .build()
        .await
        .expect("build source");
    let joiner = Node::builder()
        .with_pinc(test_p2p_config())
        .build()
        .await
        .expect("build joiner");

    const SCHEMA: &str = "type BranchNote @branchable { name: String age: Int }";
    source.add_collection(SCHEMA).await.expect("schema on source");
    joiner.add_collection(SCHEMA).await.expect("schema on joiner");

    // Documents exist before the joiner ever connects: this is the
    // late-joiner catch-up path, not live replication.
    for (name, age) in [("first", 1), ("second", 2)] {
        let response = source
            .execute(&format!(
                r#"mutation {{ create_BranchNote(input: {{name: "{name}", age: {age}}}) {{ _docID }} }}"#
            ))
            .await;
        assert!(
            response.errors.is_empty(),
            "create failed: {:?}",
            response.errors
        );
    }

    // Prefer the loopback listen address: pinc lists interface addresses in
    // arbitrary order and the first can be a NAT-side address a localhost
    // test cannot dial.
    let addr_source = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let addrs = source
                .p2p()
                .expect("source p2p")
                .listen_addresses()
                .await
                .expect("listen_addresses");
            if let Some(addr) = addrs.iter().find(|a| a.contains("@127.0.0.1:")) {
                break addr.clone();
            }
            assert!(
                Instant::now() < deadline,
                "source never exposed a loopback listen address: {addrs:?}"
            );
            edge::testing::edge().sleep(Duration::from_millis(100)).await;
        }
    };
    let joiner_p2p = joiner.p2p().expect("joiner p2p");
    joiner_p2p
        .connect_peer(&addr_source)
        .await
        .expect("connect joiner -> source");
    wait_for_connected_peer(&joiner).await;
    wait_for_connected_peer(&source).await;

    let collection_id = source
        .get_collection("BranchNote")
        .expect("get collection")
        .expect("collection exists")
        .collection_id;
    joiner_p2p
        .sync_branchable_collection(&collection_id)
        .await
        .expect("sync_branchable_collection");

    wait_for_collection_len(&joiner, "BranchNote", 2).await;

    source.shutdown().await.unwrap();
    joiner.shutdown().await.unwrap();
})
    .unwrap()
}

/// An encrypted create on one node must replicate to a peer as
/// readable plaintext: the receiver merges the encrypted blocks and fetches
/// the DEK from the writer over the KMS pubsub-RPC protocol (`encryption`
/// topic), gated by NAC/DAC policy.
///
/// A runtime with no KMS wired never gets that far: the merge falls back to
/// the legacy path (reading the raw `Encryption` block from the local
/// store), does not hold it, and the document never becomes visible on the
/// replica. The CLI and `embedded` runtimes wire the KMS
/// (crates/entry-points/cli/src/commands/start/server.rs, crates/entry-points/defra-node/src/assemble.rs);
/// this pins defra-node serving and fetching the same way.
#[cfg(feature = "pinc-hub")]
#[test]
fn encrypted_create_replicates_plaintext_to_replicator() {
    edge::testing::edge().block_on(async {
    init_tracing();

    let (hub, _hub_task) = hub().await;
    let writer = Node::builder()
        .with_pinc(hub_p2p_config(&hub))
        .build()
        .await
        .expect("build writer");
    let replica = Node::builder()
        .with_pinc(hub_p2p_config(&hub))
        .build()
        .await
        .expect("build replica");

    const SCHEMA: &str = "type SecretNote { name: String age: Int }";
    writer.add_collection(SCHEMA).await.expect("schema on writer");
    replica.add_collection(SCHEMA).await.expect("schema on replica");

    install_one_way_replicator(&writer, &replica, &["SecretNote"]).await;

    let response = writer
        .execute(
            r#"mutation { add_SecretNote(encrypt: true, input: {name: "classified", age: 7}) { _docID } }"#,
        )
        .await;
    assert!(
        response.errors.is_empty(),
        "encrypted create failed: {:?}",
        response.errors
    );

    // The writer itself must read its own encrypted document back.
    let local = writer.execute(r#"query { SecretNote { name age } }"#).await;
    assert!(
        local.errors.is_empty(),
        "writer readback failed: {:?}",
        local.errors
    );
    let local_doc = local
        .data
        .as_ref()
        .and_then(|d| d.get("SecretNote"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .expect("writer sees its own document");
    assert_eq!(
        local_doc.get("name").and_then(|v| v.as_str()),
        Some("classified")
    );
    assert_eq!(local_doc.get("age").and_then(|v| v.as_i64()), Some(7));

    // The replica must converge to the same plaintext.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = replica
            .execute(r#"query { SecretNote { name age } }"#)
            .await;
        assert!(
            response.errors.is_empty(),
            "replica query failed: {:?}",
            response.errors
        );
        let doc = response
            .data
            .as_ref()
            .and_then(|d| d.get("SecretNote"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .cloned();
        if let Some(doc) = &doc {
            if doc.get("name").and_then(|v| v.as_str()) == Some("classified")
                && doc.get("age").and_then(|v| v.as_i64()) == Some(7)
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "replica never saw the decrypted document; last: {doc:?}"
        );
        edge::testing::edge().sleep(Duration::from_millis(200)).await;
    }

    writer.shutdown().await.unwrap();
    replica.shutdown().await.unwrap();
})
    .unwrap()
}

/// The remote admission policy can close the pinc session before or after the
/// local handshake, so an admission denial can surface through several transport errors.
fn assert_refused_dial(result: defra_p2p_adapter::P2PResult<()>) {
    if let Err(error) = result {
        assert!(
            matches!(&error, defra_p2p_adapter::P2PError::Transport(reason)
                if reason.contains("timeout")
                    || reason.contains("timed out")
                    || reason.contains("not authorized")
                    // pinc's admission refuses inside the handshake.
                    || reason.contains("the peer closed during the handshake"))
                || matches!(&error, defra_p2p_adapter::P2PError::Unauthorized(reason)
                    if reason == "peer refused the connection: not authorized"
                        // A remote DENIED close without a more specific adapter cause.
                        || reason == "failed to connect: dial: peer refused the connection"),
            "refused dial failed for a reason other than a remote admission refusal or a dial timeout: {error}"
        );
    }
}

#[test]
fn refused_dial_accepts_typed_allowlist_refusal() {
    assert_refused_dial(Err(defra_p2p_adapter::P2PError::Unauthorized(
        "peer refused the connection: not authorized".into(),
    )));
}

#[test]
fn refused_dial_accepts_a_remote_admission_denial() {
    assert_refused_dial(Err(defra_p2p_adapter::P2PError::Unauthorized(
        "failed to connect: dial: peer refused the connection".into(),
    )));
}

#[test]
#[should_panic(
    expected = "refused dial failed for a reason other than a remote admission refusal or a dial timeout"
)]
fn refused_dial_rejects_unrelated_authorization_error() {
    assert_refused_dial(Err(defra_p2p_adapter::P2PError::Unauthorized(
        "local permission denied".into(),
    )));
}

/// `Node::allow_p2p_peer` is the only reachable way to widen an
/// already-running node's inbound allowlist: it must actually flow through
/// `p2p-adapter` down to `PincTransport::allow_peer`, not stop at the
/// transport layer, or an operator admitting a new peer at runtime would
/// have no way to do so short of a restart.
#[test]
fn allow_p2p_peer_authorizes_a_peer_refused_by_the_allowlist() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let node_a = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .expect("build node_a");

            // node_b starts with an explicit allowlist that excludes node_a.
            let mut config_b = test_p2p_config();
            config_b.allowlist = defra_pinc::PincAllowlistConfig::Explicit(Default::default());
            let node_b = Node::builder()
                .with_pinc(config_b)
                .build()
                .await
                .expect("build node_b");

            let addr_b = wait_for_listen_addr(&node_b).await;
            let p2p_a = node_a.p2p().expect("node_a p2p");
            let p2p_b = node_b.p2p().expect("node_b p2p");
            let peer_a = p2p_a.local_peer_id().await.expect("node_a peer id");

            assert_refused_dial(p2p_a.connect_peer(&addr_b).await);

            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                let connected = p2p_b
                    .connected_peers()
                    .await
                    .expect("node_b connected_peers");
                assert!(
                    connected.is_empty(),
                    "a peer refused by the allowlist must never appear connected"
                );
                edge::testing::edge().sleep(Duration::from_millis(50)).await;
            }

            // Clear node_a's stale local view of the refused attempt before
            // redialing, so the next connect cannot short-circuit as "already
            // connected".
            p2p_a
                .disconnect_peer(&addr_b)
                .await
                .expect("clear stale attempt");

            node_b
                .allow_p2p_peer(&peer_a)
                .await
                .expect("authorize node_a at runtime");

            p2p_a
                .connect_peer(&addr_b)
                .await
                .expect("connect after authorization");
            wait_for_connected_peer(&node_a).await;
            wait_for_connected_peer(&node_b).await;

            node_a.shutdown().await.unwrap();
            node_b.shutdown().await.unwrap();
        })
        .unwrap()
}

/// `Node::deny_p2p_peer` is the reachable way to cut off an
/// already-admitted device without a restart: this is the shape a customer
/// logout takes. Mirrors `allow_p2p_peer_authorizes_a_peer_refused_by_the_allowlist`
/// and must actually flow through `p2p-adapter` down to
/// `PincTransport::deny_peer`, and it must close the connection node_a
/// already holds, not just stop the next one.
#[test]
fn deny_p2p_peer_revokes_an_already_connected_peer() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();

            let node_a = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .expect("build node_a");

            // node_b starts with an explicit allowlist that admits node_a up front,
            // so the connection this test revokes is established normally rather
            // than through the runtime `allow_p2p_peer` path already covered above.
            let p2p_a = node_a.p2p().expect("node_a p2p");
            let peer_a = p2p_a.local_peer_id().await.expect("node_a peer id");
            let mut config_b = test_p2p_config();
            config_b.allowlist =
                defra_pinc::PincAllowlistConfig::Explicit([peer_a.clone()].into_iter().collect());
            let node_b = Node::builder()
                .with_pinc(config_b)
                .build()
                .await
                .expect("build node_b");

            let addr_b = wait_for_listen_addr(&node_b).await;
            let p2p_b = node_b.p2p().expect("node_b p2p");

            p2p_a
                .connect_peer(&addr_b)
                .await
                .expect("connect while authorized");
            wait_for_connected_peer(&node_a).await;
            wait_for_connected_peer(&node_b).await;

            node_b
                .deny_p2p_peer(&peer_a)
                .await
                .expect("revoke node_a at runtime");

            // The revoke must close the connection node_a already holds, not just
            // refuse the next one: both sides converge on no connected peers.
            wait_for_no_connected_peer(&node_b).await;
            wait_for_no_connected_peer(&node_a).await;

            // And the next connection attempt is refused: reconnecting does not
            // slip back in.
            assert_refused_dial(p2p_a.connect_peer(&addr_b).await);
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                let connected = p2p_b
                    .connected_peers()
                    .await
                    .expect("node_b connected_peers");
                assert!(
                    connected.is_empty(),
                    "a denied peer must not be able to reconnect"
                );
                edge::testing::edge().sleep(Duration::from_millis(50)).await;
            }

            // The other half, and the one that decides whether this is a revocation
            // at all: node_b must also refuse to dial node_a. Barring only the
            // inbound side leaves node_b's own reconnect sweep free to redial the
            // peer it just revoked, which would restore node_a's full stream service
            // over a connection node_b opened itself. node_a would accept happily;
            // the refusal has to come from node_b.
            let addr_a = wait_for_listen_addr(&node_a).await;
            let outbound = p2p_b.connect_peer(&addr_a).await;
            assert!(
                outbound.is_err(),
                "node_b must refuse to dial a peer it revoked, got {outbound:?}"
            );
            wait_for_no_connected_peer(&node_b).await;

            p2p_a
                .disconnect_peer(&addr_b)
                .await
                .expect("clear refused attempt");
            node_b
                .allow_p2p_peer(&peer_a)
                .await
                .expect("reauthorize node_a");
            p2p_a
                .connect_peer(&addr_b)
                .await
                .expect("connect after reauthorization");
            wait_for_connected_peer(&node_a).await;
            wait_for_connected_peer(&node_b).await;

            node_a.shutdown().await.unwrap();
            node_b.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A write admitted around shutdown either is refused before it commits or
/// commits while P2P still records its durable head marker. HTTP writes run
/// on one kept-alive connection, which outlives the accept loop, while the
/// sender of a live replicator shuts down; none may answer "committed batch
/// has undurable P2P head markers".
#[cfg(feature = "http")]
#[test]
fn shutdown_refuses_or_marks_every_write_admitted_around_it() {
    let runtime = edge::EdgeRuntime::start(edge::EdgeConfig {
        threads: std::num::NonZeroUsize::new(4),
        thread_name: "defra-node-shutdown-writes".to_string(),
        ..edge::EdgeConfig::default()
    })
    .expect("start the test network runtime");
    let network = runtime.edge().clone();
    network
        .block_on(async {
            init_tracing();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind HTTP");
            let address = listener.local_addr().expect("HTTP address");
            let sender = std::sync::Arc::new(
                Node::builder()
                    .with_edge(network.clone())
                    .with_pinc(test_p2p_config())
                    .with_http(crate::HttpConfig::with_listener(listener).expect("HTTP config"))
                    .build()
                    .await
                    .expect("build sender"),
            );
            let receiver = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .expect("build receiver");
            for node in [&*sender, &receiver] {
                node.add_collection("type Note { text: String }")
                    .await
                    .expect("add schema");
            }
            install_one_way_replicator(&sender, &receiver, &["Note"]).await;

            let client = net::http::Client::builder(network.clone())
                .pool_max_idle_per_host(1)
                .build()
                .expect("HTTP client");
            let url = format!("http://{address}/api/v0/graphql");
            let write = move |n: usize| {
                let client = client.clone();
                let url = url.clone();
                async move {
                    let body = serde_json::json!({
                        "query": format!(r#"mutation {{ add_Note(input: {{text: "w{n}"}}) {{ _docID }} }}"#)
                    });
                    match client.post(&url).json(&body).send().await {
                        Ok(response) => Some((response.status(), response.text().await.unwrap_or_default())),
                        Err(_) => None,
                    }
                }
            };
            let (status, body) = write(0).await.expect("a write before shutdown");
            assert!(status.is_success() && !body.contains("errors"), "{status} {body}");

            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let writer = network.spawn({
                let stop = std::sync::Arc::clone(&stop);
                async move {
                    let (mut committed, mut refused, mut undurable) = (0usize, 0usize, Vec::new());
                    let mut n = 1;
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        match write(n).await {
                            Some((status, body)) if body.contains("undurable") => {
                                undurable.push(format!("{status} {body}"))
                            }
                            Some((status, body)) if status.is_success() && !body.contains("errors") => {
                                committed += 1
                            }
                            _ => refused += 1,
                        }
                        n += 1;
                    }
                    (committed, refused, undurable)
                }
            });

            sender.shutdown().await.unwrap();
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let (committed, refused, undurable) = writer.await.expect("writer task");

            assert!(
                undurable.is_empty(),
                "writes committed without a durable head marker (committed {committed}, refused {refused}): {undurable:?}"
            );
            assert!(refused > 0, "no write was refused after shutdown stopped admitting requests");
            receiver.shutdown().await.unwrap();
        })
        .unwrap();
    runtime.shutdown().expect("stop the test network runtime");
}

mod acknowledgment;

struct ReplicatedDocumentProjector;

async fn wait_for_projector_peer(node: &Node, context: &defra_core::RequestContext) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !node
            .core()
            .active_peers(context)
            .await
            .expect("active peers")
            .is_empty()
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "node never reported a connected peer"
        );
        edge::testing::edge()
            .sleep(Duration::from_millis(100))
            .await;
    }
}

#[async_trait::async_trait]
impl db::DocumentMutationProjector for ReplicatedDocumentProjector {
    /// The projector reads the replica's registered owner, which a Local ACP
    /// receiver records only for a collection opted into genesis read
    /// access; the genesis names no reader in a field the collection lacks.
    fn genesis_read_access(
        &self,
        collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<db::GenesisReadAccess> {
        (collection == "ProjectedPeerDoc")
            .then(|| db::GenesisReadAccess::AddressedBy("addressee".to_owned()))
    }

    async fn reconcile(&self, _context: &db::DocumentMutationContext<'_>) -> db::Result<()> {
        Ok(())
    }

    async fn project(
        &self,
        context: &db::DocumentMutationContext<'_>,
        collection: &str,
        doc_id: &str,
    ) -> db::Result<()> {
        if collection == "ProjectedPeerDoc" && !doc_id.is_empty() {
            let system = context
                .view
                .sibling(storage::namespace::Namespace::Systemstore);
            let collection =
                db::collection::loader::load_collection_from_systemstore(&system, collection)
                    .await
                    .map_err(|e| storage::corekv::Error::Other(e.to_string()))?
                    .ok_or_else(|| storage::corekv::Error::Other("missing collection".into()))?;
            let policy = collection
                .schema()
                .policy
                .as_ref()
                .ok_or_else(|| storage::corekv::Error::Other("missing policy".into()))?;
            let acp_view = context
                .view
                .sibling(storage::namespace::Namespace::Acpstore);
            let scoped = context
                .document_acp
                .bind_transaction(acp_view.clone())
                .ok_or_else(|| storage::corekv::Error::Other("ACP cannot bind".into()))?;
            let owner = scoped
                .get_doc_owner(&policy.id, &policy.resource_name, doc_id)
                .await
                .map_err(|e| storage::corekv::Error::Other(e.to_string()))?
                .ok_or_else(|| {
                    storage::corekv::Error::Other("verified creator not registered".into())
                })?;
            if &owner == context.node_did {
                return Err(
                    storage::corekv::Error::Other("expected foreign creator".into()).into(),
                );
            }
            context
                .document_acp
                .change_node_admin_relationship(
                    acp_view,
                    context.node_did,
                    acp::Subject::wildcard(),
                    &policy.id,
                    &policy.resource_name,
                    doc_id,
                    "reader",
                    false,
                )
                .await
                .map_err(|e| storage::corekv::Error::Other(e.to_string()))?;
        }
        Ok(())
    }
}

#[test]
fn accepted_replicated_document_runs_transactional_projector() {
    edge::testing::edge().block_on(async {
        let node0 = Node::builder().enable_signing().with_node_acp_enabled().with_pinc(test_p2p_config()).build().await.unwrap();
        let node1 = Node::builder().enable_signing().with_node_acp_enabled().with_pinc(test_p2p_config())
            .with_document_projector(std::sync::Arc::new(ReplicatedDocumentProjector))
            .build().await.unwrap();
        let context0 = defra_core::RequestContext::default().with_identity(Some(node0.node_identity_did().unwrap().to_owned()));
        let context1 = defra_core::RequestContext::default().with_identity(Some(node1.node_identity_did().unwrap().to_owned()));
        let yaml = "name: P2P projection\nresources:\n  - name: records\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n      - name: delete\n";
        let policy = node0.with_identity(identity::Did::new(node0.node_identity_did().unwrap().to_owned()).unwrap()).add_dac_policy_with_counter(yaml, 1).await.unwrap();
        let policy1 = node1.with_identity(identity::Did::new(node1.node_identity_did().unwrap().to_owned()).unwrap()).add_dac_policy_with_counter(yaml, 1).await.unwrap();
        assert_eq!(policy, policy1);
        let schema = format!("type ProjectedPeerDoc @policy(id: \"{policy}\", resource: \"records\") {{ name: String, age: Int }}");
        node0.with_identity(identity::Did::new(node0.node_identity_did().unwrap().to_owned()).unwrap()).add_collection(&schema).await.unwrap();
        node1.with_identity(identity::Did::new(node1.node_identity_did().unwrap().to_owned()).unwrap()).add_collection(&schema).await.unwrap();
        let addr0 = wait_for_listen_addr(&node0).await;
        let addr1 = wait_for_listen_addr(&node1).await;
        node0.with_identity(identity::Did::new(node0.node_identity_did().unwrap().to_owned()).unwrap()).connect(std::slice::from_ref(&addr1)).await.unwrap();
        wait_for_projector_peer(&node0, &context0).await;
        wait_for_projector_peer(&node1, &context1).await;
        let collections = vec!["ProjectedPeerDoc".to_owned()];
        node0.with_identity(identity::Did::new(node0.node_identity_did().unwrap().to_owned()).unwrap()).add_p2p_collections(&collections).await.unwrap();
        node1.with_identity(identity::Did::new(node1.node_identity_did().unwrap().to_owned()).unwrap()).add_p2p_collections(&collections).await.unwrap();
        node1.with_identity(identity::Did::new(node1.node_identity_did().unwrap().to_owned()).unwrap()).add_replicator(std::slice::from_ref(&addr0), &collections, Default::default()).await.unwrap();
        node0.with_identity(identity::Did::new(node0.node_identity_did().unwrap().to_owned()).unwrap()).add_replicator(std::slice::from_ref(&addr1), &collections, Default::default()).await.unwrap();
        let response = node0.execute("mutation { add_ProjectedPeerDoc(input: {name:\"one\", age:37}) { _docID } }").await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let id = extract_created_doc_id(&response, "add_ProjectedPeerDoc");
        wait_for_collection_len(&node1, "ProjectedPeerDoc", 1).await;
        let replicated = node1.execute("query { ProjectedPeerDoc { _docID name age } }").await;
        assert!(replicated.errors.is_empty(), "{:?}", replicated.errors);
        let data = replicated.data.unwrap();
        let rows = data["ProjectedPeerDoc"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["_docID"].as_str(), Some(id.as_str()));
        assert_eq!(rows[0]["name"].as_str(), Some("one"));
        assert_eq!(rows[0]["age"].as_i64(), Some(37));
        let owner = node1.document_acp().get_doc_owner(&policy, "records", &id).await.unwrap();
        assert_eq!(owner.as_ref().map(identity::Did::as_str), node0.node_identity_did());
        assert!(node1.document_acp().check_named_permission(&identity::Did::new("did:key:reader").unwrap(), "read", &policy, "records", &id).await.unwrap());
        node0.shutdown().await.unwrap();
        node1.shutdown().await.unwrap();
    }).unwrap();
}

/// With node ACP on, a call through the unbound P2P ops names no identity and
/// is refused every read `get-p2p-peer-info` gates, as Go refuses `PeerInfo`;
/// the node reading as itself is allowed, and with node ACP off nothing is
/// refused.
#[test]
fn unbound_peer_info_reads_are_refused_only_with_node_acp() {
    edge::testing::edge()
        .block_on(async {
            let gated = Node::builder()
                .enable_signing()
                .with_node_acp_enabled()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let ops = gated.p2p().expect("p2p");
            assert!(matches!(
                ops.listen_addresses().await,
                Err(defra_p2p_adapter::P2PError::Unauthorized(_))
            ));
            assert!(matches!(
                ops.shareable_address().await,
                Err(defra_p2p_adapter::P2PError::Unauthorized(_))
            ));
            assert!(matches!(
                ops.sync_status().await,
                Err(defra_p2p_adapter::P2PError::Unauthorized(_))
            ));
            let own = own_transport_peer_id(ops).await;
            assert!(matches!(
                ops.peer_details(&own).await,
                Err(defra_p2p_adapter::P2PError::Unauthorized(_))
            ));
            let as_node = gated
                .p2p_system()
                .expect("p2p")
                .ops_for(&gated.node_context());
            assert!(as_node.listen_addresses().await.is_ok());
            assert!(as_node.shareable_address().await.is_ok());
            assert!(as_node.sync_status().await.is_ok());
            assert!(as_node.peer_details(&own).await.is_ok());
            gated.shutdown().await.unwrap();

            let open = Node::builder()
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let ops = open.p2p().expect("p2p");
            assert!(ops.listen_addresses().await.is_ok());
            assert!(ops.shareable_address().await.is_ok());
            assert!(ops.sync_status().await.is_ok());
            let own = own_transport_peer_id(ops).await;
            assert!(ops.peer_details(&own).await.is_ok());
            open.shutdown().await.unwrap();
        })
        .unwrap();
}

async fn own_transport_peer_id(
    ops: &dyn defra_p2p_adapter::P2POperations,
) -> defra_p2p_adapter::TransportPeerId {
    let id = ops.local_peer_id().await.expect("local peer ID is ungated");
    defra_p2p_adapter::TransportPeerId::new(id).expect("a canonical peer ID")
}

/// The key CIDs a closed [`KeyDeliveryGate`] refused: the first one, and how many.
#[cfg(feature = "pinc-hub")]
struct DeniedKeys {
    first: regolith::sync::OnceCell<kms::EncryptionCid>,
    count: std::sync::atomic::AtomicUsize,
}

/// A receiver-side test gate: deny remote key requests until the test opens it,
/// while recording the requested CIDs for an independent fetch.
#[cfg(feature = "pinc-hub")]
struct KeyDeliveryGate {
    inner: std::sync::Arc<dyn kms::KeyTransport>,
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    requested: std::sync::Arc<DeniedKeys>,
}

#[cfg(feature = "pinc-hub")]
#[async_trait::async_trait]
impl kms::KeyTransport for KeyDeliveryGate {
    fn name(&self) -> &'static str {
        "test-key-delivery-gate"
    }

    async fn send_request(
        &self,
        request: kms::EncodedFetchRequest,
    ) -> kms::Result<kms::TransportReplyStream> {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            let decoded: kms::FetchEncryptionKeyRequest =
                defra_core::cbor::from_slice(&request.payload).unwrap();
            for cid in decoded
                .links
                .iter()
                .filter_map(|link| kms::EncryptionCid::try_from(link.as_slice()).ok())
            {
                let _ = self.requested.first.set(cid);
                self.requested
                    .count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            return Err(kms::Error::KeyUnavailable);
        }
        self.inner.send_request(request).await
    }

    fn install_handler(&self, handler: std::sync::Arc<dyn kms::IncomingHandler>) {
        self.inner.install_handler(handler);
    }

    fn max_keys_per_request(&self) -> Option<usize> {
        self.inner.max_keys_per_request()
    }
}

#[cfg(feature = "pinc-hub")]
#[test]
#[mantra_macros::req_test("defra.encryption.peer.pending_key_arrival")]
fn remote_key_arrival_wakes_a_parked_encrypted_merge() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    edge::testing::edge()
        .block_on(async {
            let closed = Arc::new(AtomicBool::new(true));
            let requested = Arc::new(DeniedKeys {
                first: regolith::sync::OnceCell::new(),
                count: AtomicUsize::new(0),
            });
            let wrap_closed = Arc::clone(&closed);
            let wrap_requested = Arc::clone(&requested);
            let wrapper = Arc::new(move |inner: Arc<dyn kms::KeyTransport>| {
                Arc::new(KeyDeliveryGate {
                    inner,
                    closed: Arc::clone(&wrap_closed),
                    requested: Arc::clone(&wrap_requested),
                }) as Arc<dyn kms::KeyTransport>
            });
            let (hub, _hub_task) = hub().await;
            let writer = Node::builder()
                .with_pinc(hub_p2p_config(&hub))
                .build()
                .await
                .unwrap();
            let replica = Node::builder()
                .with_pinc(hub_p2p_config(&hub))
                .with_test_kms_transport_wrapper(wrapper)
                .build()
                .await
                .unwrap();
            const SCHEMA: &str = "type SecretNote { name: String age: Int }";
            writer.add_collection(SCHEMA).await.unwrap();
            replica.add_collection(SCHEMA).await.unwrap();
            install_one_way_replicator(&writer, &replica, &["SecretNote"]).await;
            let mut merges = replica.subscribe(&[crate::EventName::MergeComplete]);
            let response = writer
                .execute(r#"mutation { add_SecretNote(encrypt: true, input: {name: "classified", age: 7}) { _docID } }"#)
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            let data = response.data.unwrap();
            let doc_id = data["add_SecretNote"][0]["_docID"]
                .as_str()
                .unwrap_or_else(|| panic!("create returned no document ID: {data}"))
                .to_owned();

            let deadline = Instant::now() + Duration::from_secs(25);
            // The retry must finish denying keys and remain parked before the
            // independent fetch, so it cannot simply join an in-flight merge.
            let mut settled_since = None;
            let mut previous_requests = 0;
            let cid = loop {
                let status = replica.p2p().unwrap().sync_status().await.unwrap();
                let cid = requested.first.get().copied();
                let request_count = requested.count.load(Ordering::SeqCst);
                if request_count != previous_requests {
                    previous_requests = request_count;
                    settled_since = None;
                }
                let parked = status["pending_dags"].as_u64().unwrap_or_default() > 0
                    && status["pending_dag_retry_dispatched"].as_u64().unwrap_or_default() >= 2
                    && status["next_pending_retry_in_ms"].as_u64().unwrap_or_default() >= 6_000;
                if let Some(cid) = cid.filter(|_| parked) {
                    let since = settled_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_millis(500) {
                        break cid;
                    }
                } else {
                    settled_since = None;
                }
                assert!(Instant::now() < deadline, "root did not park on backoff: {status}");
                edge::testing::edge().sleep(Duration::from_millis(50)).await;
            };
            let observed_at = Instant::now();
            let remaining = replica.p2p().unwrap().sync_status().await.unwrap()
                ["next_pending_retry_in_ms"]
                .as_u64()
                .unwrap_or_default();
            closed.store(false, Ordering::SeqCst);
            let kms = replica.database().kms().unwrap();
            let answers = kms
                .get_keys_each(&kms::RequestContext::anonymous(), &[cid])
                .await
                .unwrap();
            assert!(answers[0].is_ok(), "independent key fetch failed: {:?}", answers[0]);
            let elapsed = u64::try_from(observed_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            let remaining = remaining.saturating_sub(elapsed);
            assert!(remaining >= 4_500, "key arrived too near the normal retry: {remaining}ms");
            let event = edge::testing::edge()
                .timeout(Duration::from_millis(3_000), async {
                    loop {
                        let event = merges.recv().await.expect("merge subscription closed");
                        if event.as_merge_complete().is_some_and(|data| data.doc_id == doc_id) {
                            break;
                        }
                    }
                })
                .await;
            assert!(event.is_ok(), "key arrival did not wake the merge before backoff");
            let result = replica.execute("query { SecretNote { name age } }").await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data.unwrap()["SecretNote"][0]["name"], "classified");
            writer.shutdown().await.unwrap();
            replica.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
fn sync_tuning_max_active_completions_reaches_node_dispatch_status() {
    edge::testing::edge()
        .block_on(async {
            for (configured, expected) in [(16, 16), (2, 2), (32, 32), (0, 1)] {
                let mut pinc = test_p2p_config();
                pinc.sync.max_active_completions = configured;
                let node = Node::builder()
                    .with_pinc(pinc)
                    .build()
                    .await
                    .expect("build P2P node");
                let status = node
                    .p2p()
                    .expect("P2P enabled")
                    .sync_status()
                    .await
                    .expect("sync status");
                assert_eq!(
                    status["request_dispatch"]["completion_capacity"],
                    serde_json::json!(expected),
                    "configured={configured}"
                );
                node.shutdown().await.expect("shutdown node");
            }
        })
        .unwrap();
}
