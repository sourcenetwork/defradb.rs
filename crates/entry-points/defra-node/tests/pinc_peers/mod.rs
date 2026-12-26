//! pinc nodes on localhost, and the GraphQL calls peer tests share.
//!
//! Each test binary including this module uses its own subset of the helpers.
#![allow(dead_code)]

use crate::clock::sleep;
use crate::outcome::Result;
pub use defra_node::Node;
use defra_node::{PeerKeySource, PincConfig};
use serde_json::Value as JsonValue;
use std::time::{Duration, Instant};

pub fn pinc_config() -> PincConfig {
    PincConfig {
        peer_key: PeerKeySource::Store,
        bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        ..Default::default()
    }
}

/// Create a document and return its ID and its genesis composite's CID.
pub async fn create(node: &Node, collection: &str, input: &str) -> Result<(String, String)> {
    let response = node
        .execute(&format!(
            "mutation {{ add_{collection}(input: {{{input}}}) {{ _docID _version {{ cid }} }} }}"
        ))
        .await;
    if response.has_errors() {
        panic!("add_{collection} failed: {:?}", response.errors);
    }
    let created = response
        .data
        .as_ref()
        .and_then(|data| data.get(format!("add_{collection}")))
        .and_then(JsonValue::as_array)
        .and_then(|items| items.first())
        .expect("created document");
    let doc_id = created
        .get("_docID")
        .and_then(JsonValue::as_str)
        .expect("_docID");
    let cid = created
        .get("_version")
        .and_then(JsonValue::as_array)
        .and_then(|versions| versions.first())
        .and_then(|version| version.get("cid"))
        .and_then(JsonValue::as_str)
        .expect("_version cid");
    Ok((doc_id.to_string(), cid.to_string()))
}

/// The address other nodes connect to `node` on.
pub async fn listen_addr(node: &Node) -> Result<String> {
    let ops = node.p2p_system().expect("p2p").ops();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let addrs = ops.listen_addresses().await?;
        if let Some(addr) = addrs.into_iter().find(|addr| addr.contains('@')) {
            return Ok(addr);
        }
        if Instant::now() >= deadline {
            panic!("no pinc listen address");
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// Keep `a` and `b` apart: each disconnects the other, so no session between
/// the two comes up, peer exchange included, until one of them connects to the
/// other again. Nodes with no hub publish to every peer they hold a session
/// with, so a test whose nodes must not hear each other keeps them apart.
pub async fn keep_apart(a: &Node, b: &Node) -> Result<()> {
    let (addr_a, addr_b) = (listen_addr(a).await?, listen_addr(b).await?);
    a.p2p_system()
        .expect("p2p")
        .ops()
        .disconnect_peer(&addr_b)
        .await?;
    b.p2p_system()
        .expect("p2p")
        .ops()
        .disconnect_peer(&addr_a)
        .await?;
    Ok(())
}

/// Connect `from` to `to` and return `to`'s peer ID.
pub async fn connect(from: &Node, to: &Node) -> Result<String> {
    let from = from.p2p_system().expect("p2p");
    let peer = to.p2p_system().expect("p2p").ops().local_peer_id().await?;
    let addr = listen_addr(to).await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    from.ops().connect_peer(&addr).await?;
    loop {
        let peers = from.ops().connected_peers().await?;
        if peers.iter().any(|connected| connected.contains(&peer)) {
            return Ok(peer);
        }
        if Instant::now() >= deadline {
            panic!("peer {peer} never connected");
        }
        sleep(Duration::from_millis(100)).await;
    }
}

pub async fn sync(node: &Node, collection: &str, doc_ids: Vec<String>) -> Result<()> {
    node.p2p_system()
        .expect("p2p")
        .ops()
        .sync_documents(collection, doc_ids, None)
        .await
        .map(|_| ())
        .map_err(Into::into)
}

pub async fn doc_ids(node: &Node, collection: &str) -> Result<Vec<String>> {
    let response = node
        .execute(&format!("query {{ {collection} {{ _docID }} }}"))
        .await;
    if response.has_errors() {
        panic!("{collection} query failed: {:?}", response.errors);
    }
    let mut ids: Vec<String> = response
        .data
        .as_ref()
        .and_then(|data| data.get(collection))
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|note| note.get("_docID").and_then(JsonValue::as_str))
        .map(str::to_string)
        .collect();
    ids.sort();
    Ok(ids)
}

/// Subscribe `to` to `collections` and give `from` a replicator pushing them
/// to it.
pub async fn replicate(from: &Node, to: &Node, collections: &[&str]) -> Result<()> {
    let collections: Vec<String> = collections.iter().map(|name| name.to_string()).collect();
    to.p2p_system()
        .expect("p2p")
        .ops()
        .add_collections(collections.clone())
        .await?;
    let addr = listen_addr(to).await?;
    from.p2p_system()
        .expect("p2p")
        .ops()
        .add_replicator(
            collections,
            Some(&addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .map_err(Into::into)
}

pub async fn wait_for_docs(node: &Node, collection: &str, expected: &[&str]) -> Result<()> {
    let mut expected: Vec<String> = expected.iter().map(|id| id.to_string()).collect();
    expected.sort();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let ids = doc_ids(node, collection).await?;
        if ids == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            panic!("{collection} {ids:?}, expected {expected:?}");
        }
        sleep(Duration::from_millis(200)).await;
    }
}
