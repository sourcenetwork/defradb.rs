//! What the rig is built from: the runtimes, the hub, the nodes and the documents.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::num::NonZeroUsize;
use std::time::Duration;

use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_node::{
    HttpConfig, Node, PeerClient, PeerKeySource, PincConfig, PincHubConfig, QueryRequest,
    TransportPeerId,
};
use identity::{Identity as _, RawIdentity};

use super::{Caller, Operation, Path, Queries};

const BIG_DOCUMENTS: usize = 256;
const BIG_BYTES: usize = 4096;
/// Above the 32 a peer may hold by default, and above the 64 callers that
/// share the one peer.
pub(super) const CALLS_PER_PEER: usize = 128;

pub(super) fn runtime(name: &str, threads: usize) -> edge::EdgeRuntime {
    edge::EdgeRuntime::start(edge::EdgeConfig {
        threads: NonZeroUsize::new(threads),
        thread_name: name.to_string(),
        deadline: Duration::from_secs(1800),
        ..edge::EdgeConfig::default()
    })
    .expect("the runtime starts")
}

/// What the benchmark needs of the host: the IPv6 loopback and a wildcard
/// socket on it that also takes IPv4 packets, since the direct caller is on
/// the one family, the relayed caller on the other, and the hub serves both.
/// Stops with the one thing the host lacks.
pub(super) fn require_dual_stack_loopback() {
    let lacks = |what: &str, error: std::io::Error| -> ! {
        panic!("p2p_rpc needs {what}, and this host has none: {error}")
    };
    if let Err(error) = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)) {
        lacks("the IPv6 loopback (::1)", error)
    }
    let takes_ipv4 = "an IPv6 wildcard socket that also takes IPv4 packets (IPV6_V6ONLY off)";
    let wildcard = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
        .unwrap_or_else(|error| lacks("an IPv6 wildcard socket", error));
    let port = wildcard.local_addr().map_or(0, |address| address.port());
    let heard = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|sender| sender.send_to(b"?", (Ipv4Addr::LOCALHOST, port)))
        .and_then(|_| wildcard.set_read_timeout(Some(Duration::from_secs(2))))
        .and_then(|()| wildcard.recv_from(&mut [0u8; 1]));
    if let Err(error) = heard {
        lacks(takes_ipv4, error)
    }
}

/// A hub that takes members on either loopback family: the wildcard takes
/// IPv4 as mapped addresses, and each member names it at its own family.
/// It names its own loopback port as its public address, which a hub on the
/// wildcard needs to start on a host with no network, so the port is picked
/// first and picked again if another process takes it in between. Returns
/// its peer ID, its port and the task that runs it.
pub(super) fn start_hub(runtime: &edge::EdgeRuntime) -> (String, u16, edge::Task<()>) {
    let edge = runtime.edge().clone();
    let mut last = None;
    for _ in 0..5 {
        let port = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
            .and_then(|socket| socket.local_addr())
            .expect("a free port")
            .port();
        let mut hub = PincHubConfig::new(
            defra_node::defra_pinc::PeerSeeds::from_arrays([0x53; 32], [0x54; 32]),
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
        );
        hub.relay = true;
        hub.public_addrs = vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))];
        hub.members = defra_node::defra_pinc::PincAllowlistConfig::AcceptAll;
        match edge.block_on(defra_node::spawn_pinc_hub(hub, edge.clone())) {
            Ok(Ok((ticket, _, task))) => {
                let id = ticket.split('@').next().expect("a ticket").to_owned();
                return (id, port, task);
            }
            Ok(Err(error)) => last = Some(error.to_string()),
            Err(error) => panic!("the hub task did not run: {error}"),
        }
    }
    panic!("the hub did not bind in 5 tries: {last:?}");
}

pub(super) fn owner_did(owner: &RawIdentity) -> String {
    let did = owner.did().unwrap();
    let public = owner.public_key_bytes();
    defra_core::signing::store_identity(
        did.as_str(),
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: owner.private_key_bytes(),
            public_key_bytes: public.clone(),
            public_key_hex: hex::encode(public),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .expect("the store takes the identity");
    did.as_str().to_owned()
}

pub(super) fn token(identity: &RawIdentity, audience: &str) -> String {
    let token = identity::new_token(
        identity,
        Duration::from_secs(6 * 3600),
        Some(audience.into()),
        None,
    )
    .unwrap();
    String::from_utf8(token).unwrap()
}

pub(super) fn pinc(bind: SocketAddr, hub: Option<String>, calls_per_peer: usize) -> PincConfig {
    let mut config = PincConfig {
        bind,
        peer_key: PeerKeySource::Store,
        load_persisted_collections: false,
        hubs: hub.into_iter().collect(),
        ..Default::default()
    };
    config.rpc_limits.calls_per_peer = calls_per_peer;
    config
}

pub(super) async fn node(
    edge: &edge::Edge,
    dir: &std::path::Path,
    config: PincConfig,
    owner: Option<(&str, TcpListener)>,
) -> Node {
    let mut builder = Node::builder()
        .data_path(dir)
        .with_edge(edge.clone())
        .with_pinc(config);
    if let Some((did, listener)) = owner {
        // Unsigned blocks on every path: a node with an identity signs what
        // HTTP writes, while a peer's write never carries the node's
        // signature, so signing is left off for both.
        builder = builder
            .with_node_identity_did(did)
            .with_identity_only()
            .with_node_acp_enabled()
            .with_http(HttpConfig::with_listener(listener).unwrap());
    }
    builder.build().await.expect("the node builds")
}

/// The server's documents: the one the small query asks for, the big
/// ones and the empty collection the creates fill.
pub(super) async fn fill(server: &Node, owner: &str) -> Queries {
    let node = server.with_identity(identity::Did::new(owner.to_owned()).unwrap());
    for sdl in [
        "type Sample { label: String }",
        "type Blob { payload: String }",
        "type Created { label: String }",
    ] {
        node.add_collection(sdl).await.unwrap();
    }
    let made = node
        .execute_request(QueryRequest::new(
            r#"mutation { add_Sample(input: [{label: "one"}]) { _docID } }"#,
        ))
        .await;
    let data = serde_json::to_value(made.data).unwrap();
    let id = data["add_Sample"][0]["_docID"].as_str().unwrap().to_owned();
    let inputs: Vec<String> = (0..BIG_DOCUMENTS)
        .map(|index| {
            let head = format!("{index:06}-");
            let payload = head.repeat(BIG_BYTES / head.len() + 1);
            format!(r#"{{payload: "{}"}}"#, &payload[..BIG_BYTES])
        })
        .collect();
    let made = node
        .execute_request(QueryRequest::new(format!(
            "mutation {{ add_Blob(input: [{}]) {{ _docID }} }}",
            inputs.join(", ")
        )))
        .await;
    assert!(!made.has_errors(), "{:?}", made.errors);
    Queries {
        small: format!(r#"query {{ Sample(docID: "{id}") {{ label }} }}"#),
        large: "query { Blob { _docID payload } }".into(),
    }
}

/// What a path answers to each operation must be what the others answer.
pub(super) async fn same_answers(roads: &[(Path, Caller)], queries: &Queries) {
    let mut seen: Vec<(Operation, String)> = Vec::new();
    for (path, caller) in roads {
        for operation in [Operation::Small, Operation::Large] {
            let response = caller
                .call(queries.text(operation, ""))
                .await
                .unwrap_or_else(|error| panic!("{} {}: {error}", path.name(), operation.name()));
            let data = serde_json::to_string(&response.data).unwrap();
            match seen.iter().find(|(seen, _)| *seen == operation) {
                Some((_, first)) => assert_eq!(&data, first, "{} differs", path.name()),
                None => seen.push((operation, data)),
            }
        }
        let tag = format!("check-{}", path.name());
        let made = caller
            .call(queries.text(Operation::Create, &tag))
            .await
            .unwrap_or_else(|error| panic!("{} create: {error}", path.name()));
        unsigned(path, caller, &made).await;
    }
    println!(
        "{}",
        serde_json::json!({ "p2p_rpc_setup": {
            "large_result_bytes": seen[1].1.len(),
            "small": seen[0].1,
        } })
    );
}

/// A create over any path must leave blocks with no signature: the stored
/// blocks of the document `made` created are read back over the same path.
async fn unsigned(path: &Path, caller: &Caller, made: &defra_node::QueryResponse) {
    let data = serde_json::to_value(&made.data).unwrap();
    let id = data["add_Created"][0]["_docID"]
        .as_str()
        .unwrap_or_else(|| panic!("{} create answered no document: {data}", path.name()));
    let commits = caller
        .call(format!(
            r#"query {{ _commits(docID: "{id}") {{ fieldName signature {{ type }} }} }}"#
        ))
        .await
        .unwrap_or_else(|error| panic!("{} commits: {error}", path.name()));
    let commits = serde_json::to_value(&commits.data).unwrap();
    let blocks = commits["_commits"].as_array().expect("a list of blocks");
    assert!(!blocks.is_empty(), "{} stored no block", path.name());
    for block in blocks {
        assert!(
            block["signature"].is_null(),
            "{} create stored a signed block: {block}",
            path.name()
        );
    }
}

/// The path a node reports for its connection to `peer`.
pub(super) async fn path_to(node: &Node, peer: &str) -> String {
    let peer = TransportPeerId::new(peer.to_owned()).unwrap();
    let details = node.p2p().unwrap().peer_details(&peer).await.unwrap();
    details
        .pointer("/connection/path")
        .and_then(|path| path.as_str())
        .unwrap_or("none")
        .to_owned()
}

/// A caller node on the IPv4 loopback that knows the server through the hub.
pub(super) async fn relay_node(edge: &edge::Edge, dir: &std::path::Path, hub_v4: &str) -> Node {
    let loopback4 = SocketAddr::from(([127, 0, 0, 1], 0));
    node(
        edge,
        dir,
        pinc(loopback4, Some(hub_v4.to_owned()), 32),
        None,
    )
    .await
}

/// The relayed caller's road: the server by peer ID alone, so no address
/// of it is ever tried.
pub(super) fn relay_client(relayed: &Node, server_id: &str, owner: &RawIdentity) -> PeerClient {
    relayed
        .peer_client(server_id, Some(token(owner, server_id)))
        .unwrap()
}
