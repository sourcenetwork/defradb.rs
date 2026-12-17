use super::{Checkpoint, CheckpointEvidence, CheckpointVerifier};
use crate::{Error, Result};

/// Verify finalized authority evidence and a state proof against the same
/// checkpoint. The state proof verifier also checks that its public statement
/// binds the checkpoint's materialized state, heads, and history commitment.
pub struct HybridCheckpointVerifier<A, P> {
    authority: A,
    state_proof: P,
}

impl<A, P> HybridCheckpointVerifier<A, P> {
    pub fn new(authority: A, state_proof: P) -> Self {
        Self {
            authority,
            state_proof,
        }
    }
}

impl<A, P> CheckpointVerifier for HybridCheckpointVerifier<A, P>
where
    A: CheckpointVerifier,
    P: CheckpointVerifier,
{
    fn verify(&self, checkpoint: &Checkpoint) -> Result<()> {
        let CheckpointEvidence::Hybrid {
            authority,
            state_proof,
        } = &checkpoint.evidence
        else {
            return Err(Error::Other(
                "checkpoint requires authority evidence and a state proof".into(),
            ));
        };
        let mut statement = Checkpoint {
            cut: checkpoint.cut,
            previous: checkpoint.previous.clone(),
            history_root: checkpoint.history_root,
            state_summary: checkpoint.state_summary.clone(),
            evidence: CheckpointEvidence::AuthoritySigned(authority.clone()),
        };
        self.authority.verify(&statement)?;
        statement.evidence = CheckpointEvidence::StateProof(state_proof.clone());
        self.state_proof.verify(&statement)
    }
}
