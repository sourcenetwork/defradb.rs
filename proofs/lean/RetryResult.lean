/-!
A transaction caller can request a type different from the attempt’s result.
The store must never commit that body or run its hooks, commit a losing try,
or discard a correctly typed winner. A competing writer keeps its own write.

Rust: crates/engine/storage/src/corekv/transact.rs
`transact`, `Checked::run`
-/
namespace RetryResult -- A transaction caller can request a type different from the attempt’s result.

def commit (wanted actual : Nat) (conflict : Bool) : Bool := -- Compare result types before engine admission.
  decide (wanted = actual) && !conflict -- A validated attempt may still lose at commit.

-- A type mismatch stops a write even without a competing writer.
theorem wrong (wanted actual : Nat) (h : wanted ≠ actual) (lost : Bool) : -- The caller cannot consume this value.
    commit wanted actual lost = false := by simp [commit, h] -- No commit means no commit hook.

-- A type match permits the winner to commit.
theorem winner (t : Nat) : commit t t false = true := by simp [commit] -- The caller can consume the result.

-- Type agreement cannot mask a storage conflict.
theorem conflict (t : Nat) : commit t t true = false := by simp [commit] -- A failed try cannot publish.

end RetryResult -- Only a correctly typed winning attempt commits once.
