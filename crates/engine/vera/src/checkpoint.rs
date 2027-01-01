//! Finalized bulletin evidence for a DefraDB compaction checkpoint.

use std::time::Duration;

pub use acp_light_client::ProofClient;
use borsh::BorshDeserialize;
use vera_client::ClientError;
pub use vera_client::{BlsSigner, VeraClient};
use vera_domain::ModuleId;
pub use vera_domain::{ConsensusPublicKey, FinalityTrust};
use vera_modules::bulletin::{keys, types::Post};
use vera_permission::{RecordResponse, RECORD_PROOF_BYTES, RECORD_RESPONSE_BYTES};

/// The publisher and namespace allowed to certify a deployment's checkpoints.
pub struct CheckpointPublisher {
    namespace: String,
    publisher: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CheckpointProofError {
    #[error("checkpoint response exceeds the maximum evidence size")]
    EvidenceTooLarge,
    #[error("invalid checkpoint response: {0}")]
    DecodeResponse(#[from] serde_json::Error),
    #[error("checkpoint record proof failed: {0}")]
    Proof(#[from] vera_permission::PermissionError),
    #[error("checkpoint signing key does not match the configured publisher")]
    IncorrectSigner,
    #[error("checkpoint record request failed: {0}")]
    ReadRecord(String),
    #[error("checkpoint publication failed: {0}")]
    Publish(String),
    #[error("checkpoint bulletin post is absent")]
    MissingPost,
    #[error("invalid checkpoint bulletin post: {0}")]
    DecodePost(std::io::Error),
    #[error("checkpoint post differs from the expected publisher or statement")]
    IncorrectPost,
}

impl CheckpointPublisher {
    pub fn new(namespace: &str, publisher: String) -> Self {
        Self {
            namespace: keys::namespace_id(namespace),
            publisher,
        }
    }

    /// The idempotent bulletin identifier for a checkpoint digest.
    pub fn post_id(&self, digest: &[u8; 32]) -> String {
        keys::generate_post_id(&self.namespace, digest)
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn record_key(&self, digest: &[u8; 32]) -> Vec<u8> {
        keys::post_key(&self.namespace, &self.post_id(digest))
    }

    /// Publish an already authorized checkpoint digest and return finalized evidence.
    ///
    /// An existing valid post also completes a retry whose earlier result was lost.
    pub async fn publish(
        &self,
        client: &VeraClient,
        proof_client: &ProofClient,
        signer: &BlsSigner,
        trust: &impl FinalityTrust,
        minimum_height: u64,
        digest: &[u8; 32],
    ) -> std::result::Result<Vec<u8>, CheckpointProofError> {
        if signer.did() != self.publisher {
            return Err(CheckpointProofError::IncorrectSigner);
        }
        let key = self.record_key(digest);
        let before = proof_client
            .fetch_and_verify_record(ModuleId::Bulletin, &key, minimum_height)
            .await
            .map_err(|error| CheckpointProofError::ReadRecord(error.to_string()))?;
        if before.record.value.is_some() {
            return self.encode_verified_evidence(trust, minimum_height, digest, &before);
        }

        let receipt = match client
            .native_create_post(signer, self.namespace(), digest, &[], "")
            .await
        {
            Err(ClientError::SubmissionUnknown {
                tx_hash, sequence, ..
            }) => client
                .confirm_submission(signer, tx_hash, sequence, Duration::from_millis(300), 400)
                .await
                .map_err(|error| {
                    CheckpointProofError::Publish(format!(
                        "could not confirm checkpoint request {tx_hash}: {error}"
                    ))
                })
                .map(Ok)?,
            result => result,
        };
        let required_height = receipt
            .as_ref()
            .ok()
            .filter(|receipt| receipt.success)
            .map_or(minimum_height, |receipt| {
                minimum_height.max(receipt.block_number)
            });
        let after = proof_client
            .fetch_and_verify_record(ModuleId::Bulletin, &key, required_height)
            .await
            .map_err(|error| CheckpointProofError::ReadRecord(error.to_string()))?;
        if after.record.value.is_none() {
            return match receipt {
                Ok(receipt) if !receipt.success => Err(CheckpointProofError::Publish(
                    "Vera refused the checkpoint bulletin submission".into(),
                )),
                Err(error) => Err(CheckpointProofError::Publish(error.to_string())),
                Ok(_) => Err(CheckpointProofError::MissingPost),
            };
        }
        self.encode_verified_evidence(trust, required_height, digest, &after)
    }

    fn encode_verified_evidence(
        &self,
        trust: &impl FinalityTrust,
        minimum_height: u64,
        digest: &[u8; 32],
        response: &RecordResponse,
    ) -> std::result::Result<Vec<u8>, CheckpointProofError> {
        let evidence = serde_json::to_vec(response)?;
        self.verify(trust, minimum_height, digest, &evidence)?;
        Ok(evidence)
    }

    /// Verify membership, finality, and authorship before accepting the digest.
    pub fn verify(
        &self,
        trust: &impl FinalityTrust,
        minimum_height: u64,
        digest: &[u8; 32],
        evidence: &[u8],
    ) -> std::result::Result<(), CheckpointProofError> {
        if evidence.len() > RECORD_RESPONSE_BYTES {
            return Err(CheckpointProofError::EvidenceTooLarge);
        }
        let response: RecordResponse = serde_json::from_slice(evidence)?;
        response.verify(
            ModuleId::Bulletin,
            &self.record_key(digest),
            minimum_height,
            trust,
            RECORD_PROOF_BYTES,
        )?;
        let value = response
            .record
            .value
            .ok_or(CheckpointProofError::MissingPost)?;
        let post = Post::try_from_slice(&value).map_err(CheckpointProofError::DecodePost)?;
        self.check_post(digest, &post)
    }

    fn check_post(
        &self,
        digest: &[u8; 32],
        post: &Post,
    ) -> std::result::Result<(), CheckpointProofError> {
        if post.id != self.post_id(digest)
            || post.namespace != self.namespace
            || post.creator_did != self.publisher
            || post.payload.as_slice() != digest
        {
            return Err(CheckpointProofError::IncorrectPost);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_post_binds_namespace_publisher_and_digest() {
        let publisher = CheckpointPublisher::new("checkpoints", "did:key:operator".into());
        let digest = [7; 32];
        let post = Post {
            id: publisher.post_id(&digest),
            namespace: publisher.namespace().into(),
            creator_did: "did:key:operator".into(),
            payload: digest.to_vec(),
            proof: vec![],
        };
        publisher.check_post(&digest, &post).unwrap();
        let variants = [
            Post {
                id: "other".into(),
                ..post.clone()
            },
            Post {
                namespace: "bulletin/other".into(),
                ..post.clone()
            },
            Post {
                creator_did: "did:key:other".into(),
                ..post.clone()
            },
            Post {
                payload: vec![8; 32],
                ..post
            },
        ];
        for variant in variants {
            assert!(matches!(
                publisher.check_post(&digest, &variant),
                Err(CheckpointProofError::IncorrectPost),
            ));
        }
    }
}
