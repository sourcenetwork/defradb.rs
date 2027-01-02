/-!
A caller may still hold a namespace view when it commits a transaction.
Refusal must never lose the direct abort callbacks or return before they finish.
Dropping the last view later must not repeat the cleanup.

Rust owner: crates/engine/datastore/src/txn.rs
`BasicTxn::commit`.
-/
namespace ViewRefusal -- A caller may still hold a namespace view when it commits a transaction.

def actions (retained : Bool) (aborts commits : List Nat) : List Nat × List Nat := -- The two lists are the callbacks the caller registered directly.
  if retained then (aborts, []) else ([], commits) -- Assume the engine would otherwise accept this write.

-- Failure to obtain exclusive ownership runs all abort work and no success work.
theorem refusal (aborts commits : List Nat) : actions true aborts commits = (aborts, []) := by -- Keep the original order of the abort list.
  rfl -- Only the detached failure side can run.

-- A successful write after releasing all views runs only success work.
theorem released (aborts commits : List Nat) : actions false aborts commits = ([], commits) := by -- An early release does not force an abort.
  rfl -- Transfer the success side exactly once.

end ViewRefusal -- Only the accepted write commits and refusal awaits cleanup.
