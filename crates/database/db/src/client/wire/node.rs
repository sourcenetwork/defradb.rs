//! The arguments and answers of the operations on the node itself: its
//! identity, signed blocks and batch signatures.

use serde::{Deserialize, Serialize};

/// The node's identity as Go's `GetNodeIdentity` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIdentityAnswer {
    /// The identity's public key, hex encoded.
    #[serde(rename = "PublicKey")]
    pub public_key: Option<String>,
    /// The identity's DID.
    #[serde(rename = "DID")]
    pub did: Option<String>,
}

/// A block and its signature, base64 encoded, for a client to verify.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedBlockAnswer {
    pub cid: String,
    pub block: String,
    pub signature: String,
}

/// A batch signature and the CIDs it covers, for the node to verify.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchVerifyBody {
    pub sig_type: String,
    pub identity: String,
    #[serde(with = "hex_bytes")]
    pub value: Vec<u8>,
    #[serde(with = "hex_bytes")]
    pub merkle_root: Vec<u8>,
    pub cid_count: usize,
    pub cids: Vec<String>,
}

/// Bytes as the hex text Go's batch signature carries them in.
pub mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(bytes: &Vec<u8>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        hex::decode(&text).map_err(serde::de::Error::custom)
    }
}
