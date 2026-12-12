/-!
A slot is either only planned or durable and released for dispatch.
Missing evidence cannot tell the application whether a released slot executed,
even when the worker opened a copy with the same journal identity.
Rust: crates/database/db/src/database/action/view_recovery.rs DB::edit_registration_checkpoint, DB::recover_bound_view_registrations;
crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections
settles a failed cancellation without replacing its durable slot.
-/

namespace ViewRegistrationJournal

-- These are the two facts the application can know before any receipt.
inductive Slot where
  | planned
  | released

-- A failed cancellation changes only action status, never the durable slot.
def stopAfterFailedCancellation (durable : Slot) (_callerPlan : Slot) : Slot := durable

-- A stale caller plan cannot turn a released submission back into a mere plan.
theorem failedCancellationKeepsReleased (callerPlan : Slot) :
    stopAfterFailedCancellation .released callerPlan = .released := by
  -- Recovery reads the untouched durable record, not the caller's copy.
  rfl

-- Only a certified handoff or a never-released plan permits retirement.
def canForget : Slot → Bool → Bool
  | .planned, _ => true
  | .released, certified => certified

-- An unused fallback retires without a negative provider assertion.
theorem unusedCanRetire : canForget .planned false = true := by
  -- The application had never released this slot.
  rfl

-- A released ID cannot be retired without an exact certified handoff.
theorem missingKeepsReleased : canForget .released false = false := by
  -- A missing receipt has no retirement authority.
  rfl

end ViewRegistrationJournal
