/-!
A retired view refresh's durable batch loses its owner key so a replacement
refresh can start. Recovery of the old batch must acknowledge only itself,
leave the replacement's action record untouched, and park ACP cleanup only
when the batch is unlanded. A landed retired batch drops the cleanup evidence
its successful registration no longer owes.

Rust: crates/database/db/src/database/action.rs retire_active_refresh,
retire_root_refresh; crates/database/db/src/database/action/view_recovery.rs
batch_owns_action, acknowledge_view_action_batch;
crates/database/db/src/database/action/view_outcome.rs
reconcile_view_action_batch, restore_completed_view_actions.
-/
namespace ViewRetiredBatch

-- Which durable batch ID owns a collection's action key; 0 means none.
def ownsKey (owner batch : Nat) : Bool := owner == batch

-- Recovery settles an old batch's action record only while it still owns the key.
def settlesRecord (owner old : Nat) : Bool := ownsKey owner old

-- A retired batch never settles the action record a replacement now owns.
theorem retired_batch_never_settles_replacement (old replacement : Nat)
    (different : replacement ≠ old) :
    settlesRecord replacement old = false := by
  simp [settlesRecord, ownsKey, different]

-- Acknowledgment deletes only the owner key that names its own batch.
def ackKey (owner batch : Nat) : Nat :=
  if owner == batch then 0 else owner

-- Acknowledging the old batch preserves the replacement's owner key.
theorem ack_preserves_replacement (old replacement : Nat) (different : replacement ≠ old) :
    ackKey replacement old = replacement := by
  simp [ackKey, different]

-- Cleanup is parked only when the batch is unlanded (park = true); a landed
-- batch drops any cleanup evidence its successful registration no longer owes.
def finishCleanup (park : Bool) (cleanup : String) : String :=
  if park then (if cleanup == "none" then "none" else "parked") else "none"

theorem failed_cleanup_is_parked (cleanup : String) (owed : cleanup ≠ "none") :
    finishCleanup true cleanup = "parked" := by
  simp [finishCleanup, owed]

theorem landed_cleanup_is_dropped (cleanup : String) :
    finishCleanup false cleanup = "none" := by
  simp [finishCleanup]

-- A retired batch with no attempt is acknowledged rather than rejected.
def retiredNoAttemptAcknowledges (owner old : Nat) : Bool := !(ownsKey owner old)

theorem retired_no_attempt_reaches_ack (old replacement : Nat) (different : replacement ≠ old) :
    retiredNoAttemptAcknowledges replacement old = true := by
  simp [retiredNoAttemptAcknowledges, ownsKey, different]

end ViewRetiredBatch
