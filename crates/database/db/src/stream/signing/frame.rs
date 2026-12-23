use bytes::Bytes;
use query::executor::QueryResponse;
use serde::{Deserialize, Serialize};

/// The client's first frame: the one mutation to run, and the Ed25519 key
/// that signs its blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStart {
    /// The GraphQL mutation.
    pub query: String,
    /// The operation to run when `query` holds more than one.
    #[serde(default, rename = "operationName")]
    pub operation_name: Option<String>,
    /// The mutation's variables.
    #[serde(default)]
    pub variables: Option<serde_json::Value>,
    /// The explicit transaction the mutation joins, if any.
    #[serde(default)]
    pub txn_id: Option<String>,
    /// The client's Ed25519 public key, hex-encoded. Its DID must be the
    /// caller's.
    pub public_key_hex: String,
}

/// The client's answer to one wave: the wave's number, and one hex-encoded
/// signature per block, in the wave's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaveAnswer {
    pub wave: u64,
    pub signatures: Vec<String>,
}

/// A frame the server sends.
#[derive(Debug, Clone)]
pub enum ServerFrame {
    /// Blocks to sign. Waves are numbered from 1 in the order the server
    /// sends them, and the next one comes only after this one's answer.
    Wave { wave: u64, blocks: Vec<Bytes> },
    /// The mutation's result: the session's last frame.
    Response(QueryResponse),
    /// A frame the server meant to send is larger than the transport
    /// carries: the session's last frame.
    MessageTooLarge,
}

/// A frame a client sends.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientFrame {
    /// The session's first frame.
    Start(SessionStart),
    /// The answer to the open wave.
    Signatures(WaveAnswer),
}

/// What the server reads: a client frame, or what the transport made of a
/// message that is not one.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// The session's first frame.
    Start(SessionStart),
    /// An answer to a wave.
    Signatures(WaveAnswer),
    /// A readable message that is not an answer; holds why.
    Malformed(String),
    /// A message that cannot be read at all, such as a binary one; holds why
    /// no answer could be read from it.
    Unreadable(String),
    /// A transport control message, such as a ping, with nothing for the
    /// session.
    KeepAlive,
}
