use cid::Cid;
use defra_core::block::Signature;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::signer::verify;
use super::{SignedError, Signer};

/// A record `body` and its author's signature over the body's DAG-CBOR
/// bytes. The record's CID covers both.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signed<T> {
    pub body: T,
    pub signature: Signature,
}

impl<T> Signed<T>
where
    T: Serialize + DeserializeOwned,
{
    pub fn sign(body: T, signer: &Signer) -> Result<Self, SignedError> {
        let signature = signer.sign(&body_bytes(&body)?)?;
        Ok(Self { body, signature })
    }

    /// The bytes a signature of `body` covers.
    pub fn signed_bytes(body: &T) -> Result<Vec<u8>, SignedError> {
        body_bytes(body)
    }

    pub fn encode(&self) -> Result<Vec<u8>, SignedError> {
        serde_ipld_dagcbor::to_vec(self).map_err(|e| SignedError::Encode(e.to_string()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SignedError> {
        serde_ipld_dagcbor::from_slice(bytes).map_err(|e| SignedError::Decode(e.to_string()))
    }

    /// The record's encoding and its CID.
    pub fn block(&self) -> Result<(Cid, Vec<u8>), SignedError> {
        let bytes = self.encode()?;
        let cid = defra_core::block::generate_cid_from_bytes(&bytes)
            .map_err(|e| SignedError::Encode(e.to_string()))?;
        Ok((cid, bytes))
    }

    /// The DID that signed the body, once the signature verifies.
    pub fn signer(&self) -> Result<String, SignedError> {
        verify(&body_bytes(&self.body)?, &self.signature)
    }
}

fn body_bytes<T>(body: &T) -> Result<Vec<u8>, SignedError>
where
    T: Serialize,
{
    serde_ipld_dagcbor::to_vec(body).map_err(|e| SignedError::Encode(e.to_string()))
}
