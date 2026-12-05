/-!
# Shared storage failures retain their cause and comparison facts

Storage can hand the same CID or retry failure to several readers. A clone
must keep the original typed cause. Comparing two failures uses the facts
captured when each was made, so cloning cannot change a comparison.

Rust owners: `crates/engine/storage/src/corekv/shared_failure.rs`
`SharedFailure::new`, `SharedFailure::eq`, and
`crates/engine/storage/src/corekv/errors.rs` `Error::from`, `Error::retry_payload`.
Rust tests check shared cause identity and how the comparison facts are captured.
-/

namespace SharedFailure

-- A shared failure keeps its original cause and the facts used for comparisons.
structure Snapshot (Cause Key : Type) where
  -- Rust shares this same cause through Arc rather than reconstructing it.
  cause : Cause
  -- These immutable facts were captured once when the failure was made.
  key : Key

-- A clone keeps the same cause and the same captured facts.
def cloneSnapshot (failure : Snapshot Cause Key) : Snapshot Cause Key :=
  -- Copying the record models sharing the cause and its frozen key.
  { cause := failure.cause, key := failure.key }

-- Cloning a failure retains its exact original cause.
theorem shared_failure_clone_retains_cause (failure : Snapshot Cause Key) :
    (cloneSnapshot failure).cause = failure.cause := by
  -- The cloned record takes this field directly from the original record.
  rfl

-- Cloning a failure retains all the facts used for equality.
theorem shared_failure_clone_retains_key (failure : Snapshot Cause Key) :
    (cloneSnapshot failure).key = failure.key := by
  -- The key is copied as a whole and is never recomputed from display text.
  rfl

-- Two failures compare equal exactly when their frozen facts are equal.
def sameFailureKey (left right : Snapshot Cause Key) : Prop :=
  -- The source itself need not implement equality or cloning.
  left.key = right.key

-- Comparing two frozen keys gives the same answer in either direction.
theorem same_failure_key_symmetric (left right : Snapshot Cause Key)
    (same : sameFailureKey left right) : sameFailureKey right left := by
  -- Ordinary equality of immutable keys is symmetric.
  exact same.symm

-- If two comparisons agree through a middle key, the outer keys agree too.
theorem same_failure_key_transitive (left middle right : Snapshot Cause Key)
    (first : sameFailureKey left middle) (second : sameFailureKey middle right) :
    sameFailureKey left right := by
  -- Ordinary equality of immutable keys is transitive.
  exact first.trans second

end SharedFailure
