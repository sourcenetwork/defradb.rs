/-!
An owner lookup can match the actor of more than one request. Only evidence
attributable to our request and authority for its exact cleanup command allow
submission. An uncertain provider reply does not release the claim.

Rust: crates/database/db/src/txn/mod.rs OwedAcpRegistration; crates/database/db/src/txn/registry/views.rs DB::claim_view_acp_cleanup, using the provider's typed authority and journal.
-/

namespace ViewAcpRecoveryEvidence

-- An owner lookup alone is deliberately absent from the allowed inputs.
def maySubmit (attributed exactAuthority : Bool) : Bool :=
  -- Both requirements must hold before touching the outside provider.
  attributed && exactAuthority

-- Submission proves both attribution and authority for the exact command.
theorem submissionNeedsBoth (attributed exactAuthority : Bool)
    (sent : maySubmit attributed exactAuthority = true) :
    attributed = true ∧ exactAuthority = true := by
  -- The submit predicate is exactly the conjunction of these two facts.
  simpa [maySubmit] using sent

-- A cleanup result determines whether its durable claim is safe to release.
inductive CleanupOutcome where
  | applied
  | unknown

-- Only an attributable applied outcome releases the claim.
def releaseClaim : CleanupOutcome → Bool
  | .applied => true
  | .unknown => false

-- A missing reply cannot release an in-flight cleanup claim.
theorem unknownKeepsClaim : releaseClaim .unknown = false := by
  -- An unknown reply is the branch that keeps the claim.
  rfl

end ViewAcpRecoveryEvidence
