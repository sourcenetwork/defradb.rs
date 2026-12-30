/-!
A retry adapter can return several scoped writers to the same attempt. Each
scope contributes validation and outcome callbacks. A later scope, even one
with no callbacks, must never erase or reorder work already registered.

Rust: crates/engine/storage/src/backends/regolith/retry.rs RegolithRetryTxn::finish_attempt_io, run_attempt
Rust: crates/engine/storage/src/corekv/callbacks.rs TxnCallbacks::append
-/
namespace RetryPhases -- A list records callbacks in the order they arrived.

def finish (held incoming : List Nat) := held ++ incoming -- Return a scope to the current attempt.

-- The first phase retains the same position even if the next phase is empty.
theorem retained (held : List Nat) : finish held [] = held := by -- Empty returns cannot clear work.
  exact List.append_nil held -- An empty suffix contributes no entries.

-- Returning two scopes after a fresh start preserves both in order.
theorem ordered (a b : List Nat) : finish (finish [] a) b = a ++ b := by -- Start with no inherited work.
  rfl -- The second registry is the suffix.

-- Combining phases separately or together gives the same registry.
theorem grouped (a b c : List Nat) : finish (finish a b) c = finish a (finish b c) := by -- In particular, no callbacks move across phases.
  exact List.append_assoc a b c -- Sequence concatenation is associative.

end RetryPhases -- The store checks validator failure and the durable outcome.
