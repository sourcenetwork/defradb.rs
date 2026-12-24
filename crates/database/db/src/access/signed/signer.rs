use defra_core::block::{Signature, SignatureHeader, SignatureType};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::RequestContext;

use super::SignedError;

/// A key that signs records, and the DID it signs as.
#[derive(Clone)]
pub struct Signer {
    config: SigningConfig,
    did: String,
}

impl Signer {
    /// The key a record published in `context` is signed with: the acting
    /// identity's own, when the request carries it or the process holds it
    /// (as a block is signed), and otherwise the node's. `None` when none is
    /// held. The signer becomes the record's author.
    pub fn resolve(context: &RequestContext, node_did: Option<&str>) -> Option<Self> {
        let caller = context.identity().filter(|did| !did.is_empty());
        let own = context
            .signing()
            .cloned()
            .and_then(Self::from_config)
            .filter(|signer| caller == Some(signer.did.as_str()))
            .or_else(|| {
                caller
                    .and_then(defra_core::signing::get_identity)
                    .and_then(Self::from_config)
                    .filter(|signer| caller == Some(signer.did.as_str()))
            });
        own.or_else(|| {
            node_did
                .and_then(defra_core::signing::get_identity)
                .and_then(Self::from_config)
        })
    }

    /// The node's own key, from its identity.
    pub fn from_identity(identity: &identity::RawIdentity) -> Option<Self> {
        let key_type = match identity.key_type() {
            crypto::KeyType::Ed25519 => SigningKeyType::Ed25519,
            crypto::KeyType::Secp256k1 => SigningKeyType::Secp256k1,
            crypto::KeyType::Secp256r1 => SigningKeyType::Secp256r1,
            crypto::KeyType::MlDsa65 => SigningKeyType::MlDsa65,
            _ => return None,
        };
        let public_key_bytes = identity.public_key_bytes();
        Self::from_config(SigningConfig {
            key_type,
            private_key_bytes: SigningConfig::private_key_bytes_from_vec(
                identity.private_key_bytes(),
            ),
            public_key_hex: hex::encode(&public_key_bytes),
            public_key_bytes,
            remote_signer: None,
            signing_authorization: None,
        })
    }

    /// The key `private_key` of type `key_type`, as an embedding application
    /// holds it; `None` when the bytes are not such a key.
    pub fn from_key_bytes(key_type: crypto::KeyType, private_key: &[u8]) -> Option<Self> {
        identity::RawIdentity::from_bytes(key_type, private_key)
            .ok()
            .as_ref()
            .and_then(Self::from_identity)
    }

    pub fn from_config(config: SigningConfig) -> Option<Self> {
        let did =
            crypto::public_key_from_string(key_type(config.key_type)?, &config.public_key_hex)
                .ok()?
                .did()
                .ok()?;
        Some(Self { config, did })
    }

    pub fn did(&self) -> &str {
        &self.did
    }

    /// The key, as blocks are signed with it.
    pub fn config(&self) -> &SigningConfig {
        &self.config
    }

    /// Whether the key signs here, with no remote signer.
    pub fn is_local(&self) -> bool {
        self.config.remote_signer.is_none() && self.config.has_local_private_key()
    }

    /// The request a signature over `bytes` is prepared under, outside the
    /// transaction that needs it.
    pub fn request(&self, bytes: Vec<u8>) -> defra_core::signing::RemoteSignatureInput {
        defra_core::signing::RemoteSignatureInput {
            data: bytes,
            key_type: self.config.key_type,
            public_key_hex: self.config.public_key_hex.clone(),
            authorization: self.config.signing_authorization.clone(),
        }
    }

    /// Whether `request` is one this key answers.
    pub fn answers(&self, request: &defra_core::signing::RemoteSignatureInput) -> bool {
        request.key_type == self.config.key_type
            && request.public_key_hex == self.config.public_key_hex
    }

    /// The signature value over `bytes`, as a prepared request is answered.
    pub fn sign_value(&self, bytes: &[u8]) -> Result<Vec<u8>, SignedError> {
        self.sign(bytes).map(|signature| signature.value)
    }

    /// The signature this key made with `value`.
    pub fn signature(&self, value: Vec<u8>) -> Signature {
        let sig_type: SignatureType = self.config.key_type.into();
        Signature::new(
            SignatureHeader::new(sig_type, self.config.public_key_hex.as_bytes().to_vec()),
            value,
        )
    }

    pub(super) fn sign(&self, bytes: &[u8]) -> Result<Signature, SignedError> {
        let failed = |reason: String| SignedError::Sign {
            did: self.did.clone(),
            reason,
        };
        let value = match &self.config.remote_signer {
            Some(remote) => remote
                .sign_sync(bytes, self.config.signing_authorization.as_ref())
                .map_err(|e| failed(e.to_string()))?,
            None => {
                let kind = key_type(self.config.key_type).ok_or_else(|| {
                    failed(format!("unsupported key type {}", self.config.key_type))
                })?;
                crypto::private_key_from_bytes(kind, &self.config.private_key_bytes)
                    .and_then(|key| key.sign(bytes))
                    .map_err(|e| failed(e.to_string()))?
            }
        };
        let sig_type: SignatureType = self.config.key_type.into();
        Ok(Signature::new(
            SignatureHeader::new(sig_type, self.config.public_key_hex.as_bytes().to_vec()),
            value,
        ))
    }
}

fn key_type(key_type: SigningKeyType) -> Option<crypto::KeyType> {
    match key_type {
        SigningKeyType::Ed25519 => Some(crypto::KeyType::Ed25519),
        SigningKeyType::Secp256k1 => Some(crypto::KeyType::Secp256k1),
        SigningKeyType::Secp256r1 => Some(crypto::KeyType::Secp256r1),
        SigningKeyType::BlsAugV1 => Some(crypto::KeyType::Bls12381),
        SigningKeyType::MlDsa65 => Some(crypto::KeyType::MlDsa65),
        _ => None,
    }
}

/// The DID whose key made `signature` over `bytes`.
pub(super) fn verify(bytes: &[u8], signature: &Signature) -> Result<String, SignedError> {
    let identity = std::str::from_utf8(&signature.header.identity)
        .map_err(|e| SignedError::Verify(format!("signer identity is not UTF-8: {e}")))?;
    let key_type = match signature.header.sig_type {
        SignatureType::ES256K => crypto::KeyType::Secp256k1,
        SignatureType::ES256 => crypto::KeyType::Secp256r1,
        SignatureType::EdDSA => crypto::KeyType::Ed25519,
        SignatureType::BLSAugV1 => crypto::KeyType::Bls12381,
        SignatureType::MlDsa65 => crypto::KeyType::MlDsa65,
    };
    let key = crypto::public_key_from_string(key_type, identity)
        .map_err(|e| SignedError::Verify(format!("invalid signer identity: {e}")))?;
    let valid = key
        .verify(bytes, &signature.value)
        .map_err(|e| SignedError::Verify(e.to_string()))?;
    if !valid {
        return Err(SignedError::Verify("signature verification failed".into()));
    }
    key.did().map_err(|e| SignedError::Verify(e.to_string()))
}
