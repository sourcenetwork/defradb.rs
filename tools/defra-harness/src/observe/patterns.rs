use regex::Regex;

pub use crate::infra::NamedPattern;

pub const DEFRA_READY_PATTERN: &str = "Providing HTTP API at";

/// Standard log patterns emitted by DefraDB nodes. A Go node's libp2p host
/// and a Rust node's pinc endpoint each log their own start line.
pub fn node_patterns() -> Vec<NamedPattern> {
    vec![
        NamedPattern {
            name: "peer_connected",
            regex: Regex::new(r"Peer connected|PeerConnect").unwrap(),
        },
        NamedPattern {
            name: "peer_disconnected",
            regex: Regex::new(r"Peer disconnected|PeerDisconnect").unwrap(),
        },
        NamedPattern {
            name: "replication_started",
            regex: Regex::new(r"Starting replication loop").unwrap(),
        },
        NamedPattern {
            name: "p2p_listening",
            regex: Regex::new(r"Created LibP2P host|pinc transport initialized").unwrap(),
        },
    ]
}
