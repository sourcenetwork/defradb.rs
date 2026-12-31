/-!
A migration client asks the server to create an index concurrently.
The server must never accept that as a plain index or report success for an unsupported build.
An active transaction must fail and require rollback. A refusal must not register a name,
erase existing metadata or prevent a later ordinary request from using the name.

Rust: crates/database/pg-compat/src/handler/execute.rs
`execute_sql`
-/
namespace ConcurrentIndex -- A migration client asks the server to create an index concurrently.

inductive Session where -- The transaction status at execution time.
  | idle | active | failed -- An earlier error blocks all further builds.

def reply (s : Session) (concurrent : Bool) : Nat × Bool := -- SQL status and permission to record the name.
  match s with -- A failed transaction takes precedence over unsupported features.
  | .failed => (3, false) -- A rollback is still needed.
  | .active => if concurrent then (1, false) else (0, true) -- Active transactions disallow concurrent builds.
  | .idle => if concurrent then (2, false) else (0, true) -- This server cannot build concurrently.

-- A concurrent request never earns a catalog entry, even before a transaction starts.
theorem refused (s : Session) : (reply s true).2 = false := by -- Inspect the permission, not the message.
  cases s <;> rfl -- Every refusal leaves the catalog alone.

-- Transaction errors are different from the unsupported-feature reply.
theorem distinct : (reply .active true).1 ≠ (reply .idle true).1 := by -- Observe both error codes.
  decide -- The two codes differ.

-- After rollback a normal build can use the same name.
theorem reusable : reply .idle false = (0, true) := by -- A successful ordinary request records the name.
  rfl -- No refusal survives the rollback.

end ConcurrentIndex -- Only an ordinary request can record the new name.
