/-!
A PostgreSQL client sends writes before Sync while another connection reads the same table.
The writer must never lose sight of its own rows or expose any of them to another client at Flush.
Sync must never publish a failed group, lose a successful group or take ownership away from an explicit transaction.
A disconnect before Sync must never commit a staged write.

Rust: crates/database/pg-compat/src/handler/execute.rs
`execute_statement`
Rust: crates/database/pg-compat/src/handler/protocol.rs
`on_sync`
Rust: crates/database/pg-compat/src/wire/process.rs
`run`, `dispatch`
-/
namespace PipelineCommit -- PostgreSQL implicit writes.

-- The writer has staged some rows. Only a successful boundary owned by
-- the pipeline can release those rows to a different connection.
def publish (rows : Nat) (explicit failed sync : Bool) : Nat := -- Newly visible rows only.
  if sync && !explicit && !failed then rows else 0 -- Neither Flush nor disconnect commits.

-- A portal error counts even when no SQL ran for the failing command.
theorem recovery (n : Nat) : publish n false true true = 0 := by -- Idle after the failed pipeline.
  rfl -- No part of the group is committed.

-- A Flush reports results but the other connection cannot read the new rows.
theorem privateUntilSync (n : Nat) : publish n false false false = 0 := by -- No final boundary yet.
  rfl -- No early publication.

-- On success there is one commit of the whole group, not just the last write.
theorem complete (n : Nat) : publish n false false true = n := by -- Sync succeeds.
  rfl -- Every staged row is visible.

-- Sync has no authority to publish an explicit transaction.
theorem callerOwned (n : Nat) (failed : Bool) : publish n true failed true = 0 := by -- BEGIN prevails.
  rfl -- COMMIT or ROLLBACK still belongs to the client.

end PipelineCommit -- Only a successful Sync publishes an implicit group.
