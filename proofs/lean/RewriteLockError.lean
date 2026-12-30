/-!
A process opens the rewrite lock. Another writer may hold it, or the filesystem
may refuse the operation. Only a busy lock warrants waiting for another program.
The operator must never lose a file error’s kind or its lock path.

Rust: crates/engine/storage/src/backends/regolith/rewrite/protocol.rs
`RewriteLock::take`, `lock_error`
-/
namespace RewriteLockError -- A process opens the rewrite lock. Another writer may hold it, or the filesystem

inductive Kind where -- Model the documented lock interface, not platform-specific error codes.
  | exists -- The environment reports lock contention as AlreadyExists.
  | other (code : Nat) -- Every other kind must remain inspectable.

def report (path : Nat) (kind : Kind) : Option (Nat × Nat) := -- No file detail means the caller receives contention advice.
  match kind with -- Classify the error before formatting it.
  | .exists => none -- Advise the caller to wait.
  | .other code => some (path, code) -- Keep path and I/O kind together.

-- An already-held lock retains the existing retry advice.
theorem busy (path : Nat) : report path .exists = none := by -- A normal conflict is not a filesystem diagnosis.
  rfl -- There is one contention kind.

-- Every non-contention error carries its own kind and the actual lock location.
theorem cause (path code : Nat) : report path (.other code) = some (path, code) := by -- Neither fact is discarded.
  rfl -- The pair is forwarded unchanged.

end RewriteLockError -- A held lock alone produces retry advice; other errors keep kind and path.
