/-!
A PostgreSQL client sends writes before Sync while another connection reads the same table.
The writer must never lose sight of its own rows or expose any of them to another client at Flush.
Sync must never publish a failed group, lose a successful group or take ownership away from an explicit transaction.
A disconnect before Sync must never commit a staged write. We count successful single-row inserts,
not SQL effects in general. The wire tests check the correspondence with the Rust listener.

Rust: crates/database/pg-compat/src/handler/execute.rs
`execute_statement`, `execute_sql`, `commit_pipeline`
Rust: crates/database/pg-compat/src/handler/mod.rs
`take_transaction`, `abandon_open_txn`
Rust: crates/database/pg-compat/src/handler/protocol.rs
`on_sync`
Rust: crates/database/pg-compat/src/wire/process.rs
`run`, `dispatch`
-/
namespace PipelineCommit -- PostgreSQL implicit writes.

inductive Status where -- The wire status is independent of the transaction handle.
  | idle -- Idle with a handle is an implicit pipeline.
  | explicitTxn -- BEGIN gives control to the caller.
  | aborted -- The caller must end the failed explicit block.

inductive Phase where -- Only a Sync can recover an extended-protocol error.
  | ready
  | awaitingSync

structure Session where -- Observe the same table from two connections.
  visible : Nat -- Rows a different connection can read.
  handle : Option Nat -- A live transaction owns its staged rows.
  status : Status
  phase : Phase

-- Only the writer can see rows in the handle.
def writer (s : Session) : Nat := s.visible + s.handle.getD 0

-- The first successful extended write opens a handle; later writes reuse it.
def execute (s : Session) : Session :=
  match s.phase with
  | .awaitingSync => s -- Skip further Execute messages until recovery.
  | .ready => { s with handle := some (s.handle.getD 0 + 1) }

-- Build a nonempty pipeline with one initial write and any number of later writes.
def group (before : Nat) : Nat → Session
  | 0 => execute ⟨before, none, .idle, .ready⟩ -- The handle starts absent.
  | n + 1 => execute (group before n) -- Do not replace earlier rows.

-- Every Execute contributes one private row and leaves committed rows alone.
theorem staged (before n : Nat) :
    group before n = ⟨before, some (n + 1), .idle, .ready⟩ := by
  induction n with -- Count rows independently of the handler's accumulator.
  | zero => rfl -- The first write acquires the handle.
  | succ n ih => rw [group, ih]; rfl -- The next write extends the same group.

-- Flush sends replies, not a transaction boundary.
def flush (s : Session) : Session := s

-- A portal or statement error can precede the next call to the SQL handler.
def report (s : Session) : Session :=
  let status := match s.status with
    | .idle => Status.idle -- The implicit handle remains available for recovery.
    | _ => Status.aborted -- An explicit block stays caller-owned.
  { s with status, phase := .awaitingSync }

-- Abandonment releases the handle without publishing anything.
def abandon (s : Session) : Session := { s with handle := none }

-- Move the handle to the commit guard before the fallible operation.
def takeTransaction (s : Session) : Option Nat × Session :=
  (s.handle, { s with handle := none, status := .idle })

inductive Reply where -- Both replies end at ReadyForQuery without a second Sync.
  | ready
  | errorThenReady

-- A failed guard never reinstalls the handle or retries previously reported rows.
def commitPipeline (s : Session) (success : Bool) : Session × Reply :=
  let (guard, next) := takeTransaction s
  match guard, success with
  | some rows, true => ({ next with visible := next.visible + rows }, .ready)
  | _, _ => (next, .errorThenReady)

-- Recover an extended error before deciding whether to attempt a commit.
def onSync (s : Session) (success : Bool) : Session × Reply :=
  let next := { s with phase := Phase.ready }
  match s.status, s.handle with
  | .idle, some _ =>
    match s.phase with
    | .awaitingSync => (abandon next, .ready) -- An error before execution counts too.
    | .ready => commitPipeline next success
  | _, _ => (next, .ready) -- Never take an explicit transaction.

-- A Simple Query ending an implicit group has its own boundary, without waiting for Sync.
def simple (s : Session) (queryOK commitOK : Bool) : Session × Reply :=
  match s.status, s.handle with
  | .idle, some _ =>
    if queryOK then commitPipeline s commitOK else (abandon s, .errorThenReady)
  | _, _ => (s, .ready) -- No implicit group to finalize.

-- At Flush the writer sees every staged row and the other reader sees none of them.
theorem privateUntilSync (before n : Nat) :
    let s := flush (group before n)
    writer s = before + (n + 1) ∧ s.visible = before := by
  rw [staged] -- Inspect both readers after any positive number of writes.
  exact ⟨rfl, rfl⟩

-- An Execute ignored during recovery cannot rescue a failed group at Sync.
theorem recovery (before n : Nat) (success : Bool) :
    onSync (execute (report (group before n))) success =
      (⟨before, none, .idle, .ready⟩, .ready) := by
  rw [staged]; rfl -- No commit is attempted, regardless of its possible result.

-- A successful Sync publishes the entire group once, even if another Sync follows.
theorem complete (before n : Nat) :
    let result := onSync (flush (group before n)) true
    result = (⟨before + (n + 1), none, .idle, .ready⟩, .ready) ∧
      onSync result.1 true = result := by
  rw [staged] -- Dropping the group or publishing only its last write breaks this.
  exact ⟨rfl, rfl⟩

-- A failed commit reports the error and leaves no handle for a later Sync to replay.
theorem failedCommit (before n : Nat) :
    let result := onSync (group before n) false
    result = (⟨before, none, .idle, .ready⟩, .errorThenReady) ∧
      onSync result.1 true = (⟨before, none, .idle, .ready⟩, .ready) := by
  rw [staged] -- The guard has already taken every staged row.
  exact ⟨rfl, rfl⟩

-- BEGIN retains the same handle at Sync, including after an extended error.
theorem callerOwned (before n : Nat) (success : Bool) :
    let s := { group before n with status := Status.explicitTxn }
    onSync s success = (s, .ready) ∧
      onSync (report s) success = ({ s with status := Status.aborted }, .ready) := by
  rw [staged] -- Neither caller-owned state can enter the implicit commit path.
  exact ⟨rfl, rfl⟩

-- A Simple Query can finish the whole group or abandon it on a statement error.
theorem simpleBoundary (before n : Nat) :
    let s := group before n
    simple s true true = (⟨before + (n + 1), none, .idle, .ready⟩, .ready) ∧
      simple s false true = (⟨before, none, .idle, .ready⟩, .errorThenReady) := by
  rw [staged] -- Neither outcome needs an extra Sync.
  exact ⟨rfl, rfl⟩

-- Dropping the connection after Flush releases the handle without committing it.
theorem disconnect (before n : Nat) :
    abandon (flush (group before n)) = ⟨before, none, .idle, .ready⟩ := by
  rw [staged]; rfl -- Only the preexisting rows survive.

end PipelineCommit -- These are model properties, not a proof of the Rust implementation.
