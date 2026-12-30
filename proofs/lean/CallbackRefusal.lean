/-!
A storage caller can receive a transaction callback failure or a latched one.
It must never lose the callback identity, reverse the reopen flag, mistake a
refusal for a conflict or unknown commit, or confuse it with a log failure.

Rust: crates/engine/storage/src/corekv/errors.rs
`Error::from`, `Error::at_commit`, `Error::commit_outcome`
-/
namespace CallbackRefusal -- A storage caller can receive a transaction callback failure or a latched one.

inductive Failure where -- Separate callbacks from the log's durability latch.
  | callback (name : Nat) (reopen : Bool) -- A callback fault carries two facts.
  | log -- A write-ahead log failure has its own cause.

def details : Failure → Option (Nat × Bool) -- Return the callback fields without parsing text.
  | .callback name reopen => some (name, reopen) -- No relabeling or change of scope.
  | .log => none -- No callback caused this failure.

-- Copying the callback facts preserves both identity and latch state.
theorem identity (name : Nat) (reopen : Bool) : -- Any callback can be reported.
    details (.callback name reopen) = some (name, reopen) := by rfl -- The fields travel together.

-- A transaction-local fault cannot turn into a reopen instruction.
theorem local_fault (name : Nat) : details (.callback name false) ≠ details (.callback name true) := by -- Distinguish both scopes.
  simp [details] -- The latch bits differ.

-- A callback that requires reopening is still not a log failure.
theorem latched (name : Nat) : details (.callback name true) ≠ details .log := by -- Classify by cause, not by severity.
  simp [details] -- Only one has callback data.

end CallbackRefusal -- Callback identity and latch state survive a known refusal.
