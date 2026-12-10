/-!+A failed read is not a failed commit. An absent record proves completion;
any other observation requires a transaction that decides from current
presence. That transaction fails a present record and never recreates an
absent one. Rust: `database/action/view_outcome.rs` `reconcile_view_actions`.
-/
namespace ViewActionOutcome
-- The first observation may have failed instead of answering presence.
inductive Observation where
  | readFailed | present | absent
  deriving DecidableEq
-- A missing record finishes immediately; other observations need a transaction.
def needsTransaction : Observation → Bool
  | .absent => false
  | _ => true
-- The transaction's result is either known completion or a settled failure.
inductive Resolution where
  | completed | failed
  deriving DecidableEq
-- Decide from the validated presence read, never from a failed observation.
def settle (present : Bool) : Resolution :=
  if present then .failed else .completed
-- A failed observation must reach the deciding transaction.
theorem read_failure_requires_transaction : needsTransaction .readFailed = true := by
  -- It is not the absent-record shortcut.
  rfl
-- A missing record can never be classified as a failed operation.
theorem absent_record_stays_completed : settle false = .completed := by
  -- The false branch preserves completion.
  rfl
-- A present record has a terminal failed outcome rather than remaining pending.
theorem present_record_is_settled : settle true = .failed := by
  -- The true branch performs conditional failure settlement.
  rfl
-- Failure settlement requires the transaction to have seen a record.
theorem failure_requires_presence (present : Bool) (failed : settle present = .failed) :
    present = true := by
  -- The absent case cannot construct this result.
  cases present <;> simp_all [settle]
end ViewActionOutcome
