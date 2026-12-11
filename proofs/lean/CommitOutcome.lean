/-!
The story. When a commit fails, the node tells the caller one of two things:
it did not commit (`aborted`), or nobody can know yet (`indeterminate`). A
commit that succeeds is `committed`. The class is decided where the storage
engine answers and converted once into the wire's word, which travels in a
JSON body and as the CLI's exit status.

What must never happen: two classes sharing a wire word or an exit status, a
class whose word reads back as another, a failure that may have landed
classed as `aborted`, or a commit that landed carrying a failure's word.

Models crates/foundation/defra-core/src/commit_outcome.rs (CommitOutcome:
exit_code), crates/engine/query/src/txn/registry.rs (WriteOutcome:
of_commit, to_commit_outcome, as_str) and
crates/engine/storage/src/backends/regolith/transaction.rs (commit_failure,
refused_before_apply).
-/
namespace CommitOutcome

-- The three classes a commit can end in.
inductive Outcome where
  | committed      -- durable and visible
  | notCommitted   -- nothing landed: running it again is safe
  | indeterminate  -- it may have landed: only a later read tells
  deriving DecidableEq, Repr

-- What the wire carries for a failed write: `WriteOutcome`.
inductive Wire where
  | aborted        -- the server did not run it
  | indeterminate  -- it may have landed
  | unknown        -- the server will not answer for the ID
  | conflictAborted -- the old typed-conflict receipt's word
  deriving DecidableEq, Repr

-- The wire word each value is written as, as `WriteOutcome::as_str` writes it.
def wireStr : Wire → String
  | .aborted => "aborted"
  | .indeterminate => "indeterminate"
  | .unknown => "unknown"
  | .conflictAborted => "transaction_conflict_aborted"

-- The class a wire word names, as `WriteOutcome::to_commit_outcome` reads it;
-- any other word names none.
def fromWire : String → Option Outcome
  | "aborted" => some .notCommitted
  | "indeterminate" => some .indeterminate
  | _ => none

-- The wire value a class carries, as `WriteOutcome::of_commit` gives it: a
-- landed commit carries none, since only a failure reports one.
def ofCommit : Outcome → Option Wire
  | .committed => none
  | .notCommitted => some .aborted
  | .indeterminate => some .indeterminate

-- The CLI's exit status for each class, as `CommitOutcome::exit_code` gives
-- it: 0 for success, 3 for aborted, 4 for indeterminate.
def exitCode : Outcome → Nat
  | .committed => 0
  | .notCommitted => 3
  | .indeterminate => 4

-- The engine's failures that matter here: refused before applying
-- anything, or failed while applying (an I/O error, a torn record).
inductive EngineFailure where
  | conflict     -- another commit won: nothing applied
  | refusal      -- a stall, a closed handle, a content mismatch: nothing applied
  | latch        -- a store latched by an earlier WAL failure: nothing applied
  | io           -- an I/O error while syncing the log: may have landed
  | corruption   -- a torn or unreadable record: may have landed
  deriving DecidableEq, Repr

-- The class of a failed commit, as `commit_failure` and
-- `Error::commit_outcome` decide it.
def classify : EngineFailure → Outcome
  | .conflict => .notCommitted
  | .refusal => .notCommitted
  | .latch => .notCommitted
  | .io => .indeterminate
  | .corruption => .indeterminate

-- Whether a failure may have left the commit on disk.
def mayHaveLanded : EngineFailure → Bool
  | .io => true
  | .corruption => true
  | _ => false

-- Every class with a wire value reads back from the word it wrote.
theorem round_trip (o : Outcome) (w : Wire) (h : ofCommit o = some w) :
    fromWire (wireStr w) = some o := by
  cases o <;> simp [ofCommit] at h
  · subst h; rfl
  · subst h; rfl

-- Two values never share a wire word.
theorem wireStr_injective (a b : Wire) (h : wireStr a = wireStr b) : a = b := by
  cases a <;> cases b <;> first | rfl | (simp [wireStr] at h)

-- Two classes never share an exit status.
theorem exitCode_injective (a b : Outcome) (h : exitCode a = exitCode b) : a = b := by
  cases a <;> cases b <;> first | rfl | (simp [exitCode] at h)

-- No class exits 1 (any other error) or 2 (a usage error), so a script
-- tells a commit's class from every other failure.
theorem exitCode_distinct_from_plain_errors (o : Outcome) :
    exitCode o ≠ 1 ∧ exitCode o ≠ 2 := by
  cases o <;> decide

-- A commit that landed carries no failure word.
theorem committed_carries_no_outcome : ofCommit .committed = none := rfl

-- The old typed-conflict word names no class.
theorem old_word_is_no_class : fromWire (wireStr .conflictAborted) = none := rfl

-- The bound's word names no class either: it says the node will not answer.
theorem unknown_word_is_no_class : fromWire (wireStr .unknown) = none := rfl

-- A failure that may have landed is never classed aborted: a caller that
-- runs an aborted transaction again never applies it twice.
theorem landed_is_never_aborted (f : EngineFailure) (h : mayHaveLanded f = true) :
    classify f ≠ .notCommitted := by
  cases f <;> simp [mayHaveLanded, classify] at h ⊢

-- A refusal is always classed aborted, so the caller may run it again.
theorem refusal_is_aborted (f : EngineFailure) (h : mayHaveLanded f = false) :
    classify f = .notCommitted := by
  cases f <;> simp [mayHaveLanded, classify] at h ⊢

-- A typed latch refusal applies nothing, so the caller may run it again.
theorem latch_is_aborted : classify .latch = .notCommitted := rfl

end CommitOutcome
