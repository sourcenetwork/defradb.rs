/-!
The story. A Postgres client runs `CREATE TABLE ... REFERENCES`, `CREATE TABLE
... PRIMARY KEY`, `CREATE INDEX` and `ALTER TABLE ... ADD FOREIGN KEY`. The
server remembers what each one declared (a foreign key, an index, a primary
key) in one published record that every session reads. Inside `BEGIN ... COMMIT`
a statement must not write that shared record at once, because the block can
still be rolled back. Instead each statement appends a change to a private
log that lives with the session's transaction. `COMMIT` replays the log onto
the published record in one swap; `ROLLBACK` throws the log away. The replay is
done by a hook that `BEGIN` registered on the transaction, to which `COMMIT`
hands the log just before it asks the database to commit; a transaction that
ends without committing takes the hand-over back (a callback registered on the
transaction does), the hook reads nothing of the session, so a commit whose
caller went away still publishes when it lands, and a session that ends with a
block open leaves its log in the dead connection.

What must never happen: a rolled-back block leaves a trace in the published
record; another session sees a change before its block commits; a block cannot
see its own changes; or a commit publishes something different from what the
block's statements would have published one by one outside a block.

Rust: crates/database/pg-compat/src/metadata.rs DdlMetadata, DdlChange;
crates/database/pg-compat/src/handler/ddl.rs register_ddl, staged_ddl,
publication, hand_over, publish_ddl, ddl_view;
crates/database/pg-compat/src/handler/mod.rs handle_begin_single,
handle_commit_single, handle_discard_single, abandon_open_txn.
-/
namespace PgDdlTransaction

-- One thing a DDL statement declares. The number names the declaration.
inductive Change where
  | foreignKey (id : Nat)  -- an `ON DELETE CASCADE` or plain reference
  | index (id : Nat)       -- a named index
  | primaryKey (id : Nat)  -- the primary key of a table
deriving DecidableEq

-- The published record: one list per kind, oldest first, like the Rust vectors.
structure Meta where
  foreignKeys : List Nat  -- every registered reference
  indexes : List Nat      -- every registered index
  primaryKeys : List Nat  -- every registered primary key

-- Apply one change: it goes at the end of the list of its own kind.
def apply (m : Meta) : Change → Meta
  | Change.foreignKey id => { m with foreignKeys := m.foreignKeys ++ [id] }
  | Change.index id => { m with indexes := m.indexes ++ [id] }
  | Change.primaryKey id => { m with primaryKeys := m.primaryKeys ++ [id] }

-- Publish a log: apply its changes in statement order, as one value.
def publish (m : Meta) (log : List Change) : Meta := log.foldl apply m

-- A session's view while its block is open: the published record with its
-- own log applied. Nobody else gets this value.
def view (m : Meta) (log : List Change) : Meta := publish m log

-- One session's block: the record every session reads, and the private log
-- of the changes its open transaction has staged. The log is empty outside a
-- block.
structure Session where
  published : Meta       -- what every session reads
  log : List Change      -- what this transaction has staged, oldest first

-- A statement inside a block appends its change to the log and writes nothing
-- else.
def stage (s : Session) (c : Change) : Session := { s with log := s.log ++ [c] }

-- COMMIT publishes the log in one step and empties it.
def commit (s : Session) : Session := { published := publish s.published s.log, log := [] }

-- ROLLBACK, ABORT, a failed COMMIT and a session that ends all do this: the
-- log is dropped and the published record stays as it was.
def rollback (s : Session) : Session := { s with log := [] }

-- Stage a whole run of statements, one after the other.
def stageAll (s : Session) (changes : List Change) : Session := changes.foldl stage s

-- The foreign keys a log declares, oldest first.
def logForeignKeys (log : List Change) : List Nat :=
  log.filterMap fun
    | Change.foreignKey id => some id
    | _ => none

-- Promise 1: an empty log publishes nothing, so a block that declared nothing
-- leaves the record as it was.
theorem publish_nil (m : Meta) : publish m [] = m := by
  rfl  -- no change to apply

-- Promise 2: a block's statements, committed together, publish exactly what
-- they would have published one by one outside a block, in the same order.
theorem publish_append (m : Meta) (a b : List Change) :
    publish m (a ++ b) = publish (publish m a) b := by
  simp [publish, List.foldl_append]  -- folding over a concatenation is two folds

-- Promise 3: a commit publishes the block's references exactly: the old ones,
-- then the block's, in statement order. Nothing else is added or lost.
theorem publish_foreign_keys (m : Meta) (log : List Change) :
    (publish m log).foreignKeys = m.foreignKeys ++ logForeignKeys log := by
  induction log generalizing m with
  | nil => simp [publish, logForeignKeys]  -- nothing was staged
  | cons c rest ih =>  -- split off the first staged statement
    have step : publish m (c :: rest) = publish (apply m c) rest := rfl
    rw [step, ih]  -- publish the rest from the record after the first
    cases c <;> simp [apply, logForeignKeys, List.append_assoc]  -- only a reference extends this list

-- Promise 4: a commit never removes or reorders anything already published.
theorem publish_keeps_published (m : Meta) (log : List Change) (f : Nat)
    (h : f ∈ m.foreignKeys) : f ∈ (publish m log).foreignKeys := by
  rw [publish_foreign_keys]  -- the old list is the front of the new list
  exact List.mem_append_left _ h  -- so the old reference is still there

-- Staging a statement never touches the published record, so no other session
-- can see a change before its block commits (this is the promise the old
-- global record broke).
theorem stage_all_leaves_published (s : Session) (changes : List Change) :
    (stageAll s changes).published = s.published := by
  induction changes generalizing s with
  | nil => rfl  -- nothing staged
  | cons c rest ih => exact ih (stage s c)  -- each step keeps the record

-- Staging keeps what the transaction already staged and adds the new changes
-- after it, in statement order.
theorem stage_all_log (s : Session) (changes : List Change) :
    (stageAll s changes).log = s.log ++ changes := by
  induction changes generalizing s with
  | nil => simp [stageAll]  -- nothing was added
  | cons c rest ih =>  -- the first statement goes on the end, the rest follow
    have step : stageAll s (c :: rest) = stageAll (stage s c) rest := rfl
    rw [step, ih]  -- the rest stage onto the log that holds the first
    simp [stage, List.append_assoc]  -- regroup the concatenation

-- Promise 5: a rolled-back block leaves no trace. Whatever the block staged,
-- the published record afterwards is the one before it, so a later DELETE
-- cannot follow a reference of the block.
theorem rollback_leaves_no_trace (s : Session) (changes : List Change) :
    (rollback (stageAll s changes)).published = s.published := by
  simp [rollback, stage_all_leaves_published]  -- staging never wrote it

-- Promise 6: a committed block publishes its changes, applied to the record
-- in statement order, and empties its log.
theorem commit_publishes_the_log (s : Session) (changes : List Change) :
    (commit (stageAll s changes)).published = publish s.published (s.log ++ changes) := by
  simp [commit, stage_all_leaves_published, stage_all_log]  -- publish what was staged

-- A commit leaves nothing staged, so the next block starts with an empty log.
theorem commit_empties_the_log (s : Session) : (commit s).log = [] := by
  rfl  -- nothing is left staged after a commit

-- A rollback leaves nothing staged, so the next block starts with an empty log.
theorem rollback_empties_the_log (s : Session) : (rollback s).log = [] := by
  rfl  -- nothing is left staged after a rollback

-- Promise 7: the block sees its own changes, so a DELETE inside the block
-- cascades through a reference the same block declared.
theorem block_sees_its_own (m : Meta) (log : List Change) (f : Nat)
    (staged : f ∈ logForeignKeys log) : f ∈ (view m log).foreignKeys := by
  rw [view, publish_foreign_keys]  -- the view is the published record plus the log
  exact List.mem_append_right _ staged  -- the block's references are the tail

-- Promise 8: the block's view is exactly what its commit publishes, so what
-- the block saw is what everyone sees after COMMIT.
theorem view_is_the_commit (m : Meta) (log : List Change) :
    view m log = publish m log := by
  rfl  -- the same fold

-- Promise 9: a session that is not in a block has no log and sees the
-- published record itself, and autocommit publishing one statement at once is
-- a log of one change committed straight away.
theorem autocommit_is_a_log_of_one (m : Meta) (c : Change) :
    publish m [c] = apply m c := by
  rfl  -- one change, one step

-- COMMIT hands the log to the publish hook and empties the session's own copy.
-- The pair is what the hook will find: the session after the hand-over, and
-- the changes handed over.
def handOver (s : Session) : Session × List Change := ({ s with log := [] }, s.log)

-- The hook, once the commit is durable: publish what was handed over.
def runHook (m : Meta) (handed : List Change) : Meta := publish m handed

-- A session that ends with a block open: nothing runs, and its log stays in
-- the connection that no one can read.
def abandon (s : Session) : Session := s

-- Promise 11: handing over writes nothing to the published record. A commit
-- the database refuses, whose hand-over is taken back, leaves the record as it
-- was.
theorem hand_over_leaves_published (s : Session) :
    (handOver s).1.published = s.published := by
  rfl  -- only the log moves

-- Promise 12: the hook publishes exactly what an immediate commit would have.
theorem hook_publishes_the_commit (s : Session) :
    runHook (handOver s).1.published (handOver s).2 = (commit s).published := by
  rfl  -- the same fold over the same log

-- Promise 13: a refused commit leaves the same session a rollback leaves.
theorem refused_commit_is_a_rollback (s : Session) :
    (handOver s).1 = rollback s := by
  rfl  -- the log is emptied, the record untouched

-- Promise 14: a session that ends with a block open publishes nothing,
-- whatever the block staged.
theorem abandon_publishes_nothing (s : Session) (changes : List Change) :
    (abandon (stageAll s changes)).published = s.published := by
  exact stage_all_leaves_published s changes  -- staging never wrote it

-- Promise 15: the hook reads nothing of the session, only what was handed
-- over, so what a commit publishes does not depend on whether the caller that
-- submitted it is still there: two sessions that handed over the same log
-- publish the same record.
theorem hook_ignores_the_session (m : Meta) (s t : Session) (h : s.log = t.log) :
    runHook m (handOver s).2 = runHook m (handOver t).2 := by
  simp [handOver, h]  -- the handed-over log is the same list

-- The log is written one record at a time, each appended to the end of what
-- the session already holds; reading it back gives the statements in order.
def appendRecords (held : List Change) (records : List Change) : List Change :=
  records.foldl (fun log c => log ++ [c]) held

-- Promise 10: appending record by record to the session's log gives the same
-- list as staging all the statements at once.
theorem append_records_is_concatenation (held records : List Change) :
    appendRecords held records = held ++ records := by
  induction records generalizing held with
  | nil => simp [appendRecords]  -- nothing to append
  | cons c rest ih =>  -- the first record goes on the end, the rest follow
    simp only [appendRecords, List.foldl_cons] at ih ⊢
    rw [ih]  -- the rest append to the log that already holds the first
    simp [List.append_assoc]  -- regroup the concatenation

end PgDdlTransaction
