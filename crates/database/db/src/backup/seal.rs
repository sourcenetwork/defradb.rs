//! The node's seal over a backup's trailer (`defra.backup.car.seal`): the
//! node identity signs the trailer's claims, and a reader checks the signature
//! and names its signer.
//!
//! A seal signs [`car::seal_message`]'s bytes, never a block's, so a seal can
//! never be replayed as a block signature. The signature scheme is the node
//! identity's own, as a document block's signature is
//! (`crate::block::builder`), and its verification is the same
//! (`crypto::PublicKey::verify`).
//!
//! A node with no identity writes no seal, and a file with no seal verifies
//! like one with a seal a reader does not check: the seal is reported, never
//! required, unless the caller names the signer it expects. A node whose
//! identity is a registered remote signer has an identity like any other, and
//! seals with that signer: its file is not left unsealed as a node without one
//! (`defra.backup.car.seal`).

use std::sync::Arc;

use defra_core::block::SignatureType;
use defra_core::signing::{RemoteSigner, SigningKeyType};
use identity::{FullIdentity as _, Identity as _, RawIdentity};

use crate::backup::BackupError;

/// How a node signs a seal: with the private key it holds, or through the
/// remote signer its identity is registered to.
enum NodeKey {
    /// The node's own key.
    Local(Arc<RawIdentity>),
    /// A signer that holds no private key here: a registered identity whose
    /// key is the signer's.
    Remote(Arc<dyn RemoteSigner>),
}

/// A database's sealer: the node identity signs each trailer it finishes.
///
/// The signature travels in the trailer record, so the trailer's claims are
/// frozen first ([`car::ArchiveWriter::claims`]) and the trailer written once
/// the seal exists ([`car::ArchiveWriter::finish_with`]): a remote signer takes
/// as long as it takes, and the file is never left with a trailer it cannot
/// seal.
pub struct NodeSigner {
    /// The signature algorithm's own name, as a block signature header writes
    /// it (`defra.backup.car.format.records`).
    sig_type: String,
    /// The signer's public key, hex, as a block signature's identity holds it.
    identity: Vec<u8>,
    key: NodeKey,
}

impl NodeSigner {
    /// The signer of the node whose key is `identity`.
    pub fn local(identity: Arc<RawIdentity>) -> crate::Result<Self> {
        let sig_type = signature_type(identity.key_type())
            .ok_or_else(|| seal_failure(seal_key_refusal(identity.key_type().to_string())))?;
        Ok(Self {
            sig_type: signature_type_name(sig_type).to_owned(),
            identity: identity.pub_key().to_hex_string().into_bytes(),
            key: NodeKey::Local(identity),
        })
    }

    /// The signer of the node whose identity is registered to `signer`, with
    /// `public_key_hex` its public key: a node started with a registered
    /// remote signer holds no private key, and seals through the signer
    /// (`defra.backup.car.seal`).
    pub fn remote(
        key_type: SigningKeyType,
        public_key_hex: String,
        signer: Arc<dyn RemoteSigner>,
    ) -> crate::Result<Self> {
        let sig_type = signature_type_from_signing(key_type)
            .ok_or_else(|| seal_failure(seal_key_refusal(key_type.to_string())))?;
        Ok(Self {
            sig_type: signature_type_name(sig_type).to_owned(),
            identity: public_key_hex.into_bytes(),
            key: NodeKey::Remote(signer),
        })
    }

    /// The seal over `trailer`'s claims.
    pub async fn seal(&self, trailer: &car::TrailerRecord) -> crate::Result<Option<car::Seal>> {
        let message = car::seal_message(trailer);
        let value = match &self.key {
            NodeKey::Local(identity) => identity.sign(&message).map_err(|error| {
                BackupError::Archive(car::Error::Seal(format!(
                    "failed to sign the backup trailer: {error}"
                )))
            })?,
            NodeKey::Remote(signer) => {
                let mut answers = signer
                    .sign_batch(vec![Arc::from(message)], None)
                    .await
                    .into_iter();
                let signature = answers.next().ok_or_else(|| {
                    BackupError::Archive(car::Error::Seal(
                        "the remote signer answered no signature for the backup trailer".to_owned(),
                    ))
                })?;
                signature.map_err(|error| {
                    BackupError::Archive(car::Error::Seal(format!(
                        "the remote signer failed to sign the backup trailer: {error}"
                    )))
                })?
            }
        };
        Ok(Some(car::Seal {
            sig_type: self.sig_type.clone(),
            identity: self.identity.clone(),
            value,
        }))
    }
}

/// The block signature type a registered identity's key type signs with, or
/// `None` for one this version cannot verify a seal of (BLS is the Orbis
/// ring's, and a seal's verifier names no BLS algorithm).
fn signature_type_from_signing(key_type: SigningKeyType) -> Option<SignatureType> {
    match key_type {
        SigningKeyType::Ed25519 => Some(SignatureType::EdDSA),
        SigningKeyType::Secp256k1 => Some(SignatureType::ES256K),
        SigningKeyType::Secp256r1 => Some(SignatureType::ES256),
        SigningKeyType::MlDsa65 => Some(SignatureType::MlDsa65),
        SigningKeyType::Ed25519MlDsa65 => Some(SignatureType::Ed25519MlDsa65),
        // BLS is the Orbis ring's, whose signatures a seal's verifier names no
        // algorithm for.
        _ => None,
    }
}

/// The seal a database's export writes over `trailer`'s claims
/// (`defra.backup.car.seal`): the node identity's own key, the registered
/// remote signer its identity names, or none for a node without an identity.
///
/// A node with a registered identity and no local key seals through the
/// signer the signing store holds for it. One whose identity names no signer
/// this process can reach is refused: a file the node meant to seal is never
/// written unsealed without saying so.
pub async fn seal_with(
    database: &crate::DB,
    trailer: &car::TrailerRecord,
) -> crate::Result<Option<car::Seal>> {
    if let Some(identity) = database.node_identity() {
        let signer = NodeSigner::local(identity)?;
        return signer.seal(trailer).await;
    }
    let Some(did) = database.node_identity_did() else {
        return Ok(None);
    };
    let config = defra_core::signing::get_identity(did).ok_or_else(|| {
        BackupError::Archive(car::Error::Seal(format!(
            "the node identity {did} is registered nowhere this node can reach, so its backup \
             would be written with no seal"
        )))
    })?;
    let signer = config.remote_signer.clone().ok_or_else(|| {
        BackupError::Archive(car::Error::Seal(format!(
            "the node identity {did} holds no key here and names no remote signer, so its backup \
             would be written with no seal"
        )))
    })?;
    let signer = NodeSigner::remote(config.key_type, config.public_key_hex.clone(), signer)?;
    signer.seal(trailer).await
}

/// A seal's failure, as the archive error a reader reports.
fn seal_failure(message: String) -> crate::Error {
    BackupError::Archive(car::Error::Seal(message)).into()
}

/// The signer of `trailer`'s seal, its DID, once the seal verifies, or `None`
/// for a file with no seal (`defra.backup.car.seal`).
///
/// The seal's own header says which algorithm and which key signed, so a
/// reader names the signer only after the signature over the trailer's claims
/// verifies. A seal whose algorithm this version cannot verify is refused
/// naming it, rather than reported unverified.
pub fn verify(trailer: &car::TrailerRecord) -> crate::Result<Option<String>> {
    let Some(seal) = &trailer.seal else {
        return Ok(None);
    };
    // The algorithm first: a seal naming one this version cannot verify is
    // refused for that, whatever its identity's bytes are.
    let key_type = key_type_named(&seal.sig_type)
        .ok_or_else(|| BackupError::SealUnknownType(seal.sig_type.clone()))?;
    let identity = std::str::from_utf8(&seal.identity)
        .map_err(|_| BackupError::SealUnreadable(seal.sig_type.clone()))?;
    let public_key = crypto::public_key_from_string(key_type, identity)
        .map_err(|_| BackupError::SealUnreadable(seal.sig_type.clone()))?;
    let message = car::seal_message(trailer);
    // A signature over other bytes is a failed check, not a seal that cannot
    // be read: both a rejected signature and a malformed one name the signer
    // whose seal did not verify.
    let did = public_key
        .did()
        .map_err(|_| BackupError::SealUnreadable(seal.sig_type.clone()))?;
    match public_key.verify(&message, &seal.value) {
        Ok(true) => Ok(Some(did)),
        Ok(false) | Err(_) => Err(BackupError::SealInvalid(did).into()),
    }
}

/// The seal's signer DID once it verifies, refusing one by another identity
/// than `expected` (`defra.backup.car.seal.verify`).
pub fn verify_as(trailer: &car::TrailerRecord, expected: &str) -> crate::Result<Option<String>> {
    match verify(trailer)? {
        Some(did) if did == expected => Ok(Some(did)),
        Some(did) => Err(BackupError::SealOtherSigner {
            signed: did,
            expected: expected.to_owned(),
        }
        .into()),
        None => Err(BackupError::SealMissing(expected.to_owned()).into()),
    }
}

/// The refusal `error` gives for the file at `path`, when it is the seal's: a
/// missing seal names the file (`defra.backup.car.seal.verify`). `None` for
/// any other error, which keeps its own text.
pub fn refusal(error: &BackupError, path: &std::path::Path) -> Option<String> {
    match error {
        BackupError::SealMissing(expected) => Some(format!(
            "backup {} is not sealed, and --signer names {expected}",
            path.display()
        )),
        BackupError::SealInvalid(_)
        | BackupError::SealUnknownType(_)
        | BackupError::SealUnreadable(_)
        | BackupError::SealOtherSigner { .. } => Some(error.to_string()),
        _ => None,
    }
}

/// The block signature type a key type signs with, or `None` for one that
/// cannot sign a block (BLS is the Orbis ring's, through a remote signer).
fn signature_type(key_type: crypto::KeyType) -> Option<SignatureType> {
    match key_type {
        crypto::KeyType::Ed25519 => Some(SignatureType::EdDSA),
        crypto::KeyType::Secp256k1 => Some(SignatureType::ES256K),
        crypto::KeyType::Secp256r1 => Some(SignatureType::ES256),
        crypto::KeyType::MlDsa65 => Some(SignatureType::MlDsa65),
        crypto::KeyType::Ed25519MlDsa65 => Some(SignatureType::Ed25519MlDsa65),
        _ => None,
    }
}

/// Why a node whose identity cannot sign a block cannot seal a backup: its
/// export is refused rather than left unsealed (`defra.backup.car.seal`).
fn seal_key_refusal(key_type: String) -> String {
    format!("the node identity's key type ({key_type}) cannot sign a backup trailer")
}

/// The string a seal writes its algorithm with: a block signature header's own
/// (`defra.backup.car.format.records`).
fn signature_type_name(sig_type: SignatureType) -> &'static str {
    match sig_type {
        SignatureType::ES256K => "ES256K",
        SignatureType::ES256 => "ES256",
        SignatureType::EdDSA => "EdDSA",
        SignatureType::BLSAugV1 => "BLS_AUG_V1",
        SignatureType::MlDsa65 => "ML-DSA-65",
        SignatureType::Ed25519MlDsa65 => "EdDSA-MLDSA65",
    }
}

/// The key type a seal's algorithm names, when this version can verify it.
fn key_type_named(name: &str) -> Option<crypto::KeyType> {
    match name {
        "EdDSA" => Some(crypto::KeyType::Ed25519),
        "ES256K" => Some(crypto::KeyType::Secp256k1),
        "ES256" => Some(crypto::KeyType::Secp256r1),
        "ML-DSA-65" => Some(crypto::KeyType::MlDsa65),
        "EdDSA-MLDSA65" => Some(crypto::KeyType::Ed25519MlDsa65),
        _ => None,
    }
}
