//! JWT claims structure for identity tokens.

use serde::{Deserialize, Serialize};

/// JWT claims structure for identity tokens.
///
/// Contains standard JWT claims plus custom claims for identity-specific data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityClaims {
    /// Subject: the legacy token's hex-encoded public key. A key-reference
    /// token omits it and names its key in the protected header's `kid`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sub: String,

    /// Issuer: the legacy token's DID. A key-reference token omits it and
    /// derives the DID from the key resolved through `kid`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub iss: String,

    /// Expiration time (Unix timestamp)
    pub exp: u64,

    /// Not before time (Unix timestamp)
    pub nbf: u64,

    /// Issued at time (Unix timestamp)
    pub iat: u64,

    /// Audience (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<Vec<String>>,

    /// Authorized account (optional)
    #[serde(rename = "authorized_account", skip_serializing_if = "Option::is_none")]
    pub authorized_account: Option<String>,

    /// Key type (ed25519 or secp256k1)
    pub key_type: String,
}
