/-!
A missing worker record can be acknowledged only with an exact DB receipt.
Rust: `crates/database/db/src/database/action/view_recovery.rs`,
`DB::recover_bound_view_registrations`.
-/

namespace ViewRegistrationHandoffRecovery

-- The DB already checked the handoff belongs to the same attempt.
def mayRetire (durableExactReceipt acknowledged : Bool) : Bool :=
  durableExactReceipt && acknowledged

-- A replayed acknowledgement cannot retire an attempt with no DB receipt.
theorem retirementRequiresReceipt (receipt ack : Bool)
    (h : mayRetire receipt ack = true) : receipt = true := by
  -- Retirement requires both checks, not just the worker's reply.
  have checks : receipt = true ∧ ack = true := by
    simpa [mayRetire, Bool.and_eq_true] using h
  exact checks.1

end ViewRegistrationHandoffRecovery
