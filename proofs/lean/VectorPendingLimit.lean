/-!
# VectorPendingLimit: what a deferred vector index's pendingLimit decides

The story, in plain words. A deferred vector index keeps a pending set: one
entry per document whose latest write the graph has not taken yet. Its
`deferred: {pendingLimit: N}` decides where each write goes. A negative N never
stops deferring. Zero writes the graph inline and leaves nothing pending. A
positive N is a soft limit: a write that would give a document its first
pending entry is refused once the pending set the write can see holds N
documents; a write to a document that already has an entry replaces it. A
replicated write (a merge of a peer's change) skips the limit: the limit bounds
this node's own writers, and replication never stalls on it.

The count is the pending set itself, as the writing transaction sees it, read
by a scan that stops at N. Nothing else is kept, so undoing work (a statement
that rolls back, an aborted transaction, a crash) undoes the count with it.
The earlier design kept a reservation counter beside the store, which a
statement rollback could leave one too high for good; `external_rollback_leaks`
shows that.

What must never happen: a negative limit refuses, zero leaves an entry, a
replacement is refused, a replicated write is refused, a new document is let in when the set is full, a scan
that stops at the limit decides differently from a full count, undone work
leaves a count behind, a `deferred` object is accepted without
`maintenance: DEFERRED`.

Rust anchors: `crates/foundation/schema/src/vector_pending_limit.rs`
`DeferredVectorIndexConfig::limit`; `crates/database/db/src/index/vector/index/deferred.rs`
`VectorIndex::landing`; `crates/database/db/src/index/vector/pending/mod.rs`
`count_pending_up_to`, `holds_pending`; `crates/database/db/src/index/manager/mod.rs`
`IndexManager::for_replicated_writes`; `crates/foundation/schema/src/vector_maintenance.rs`
`VectorIndexMaintenance::as_str`, `from_name`; `crates/foundation/schema/src/index.rs`
`VectorIndexDescription::creation_errors`.
-/

namespace VectorPendingLimit

-- The three behaviours a pendingLimit selects (`schema::PendingLimit`).
inductive Limit where
  -- Every write defers.
  | unbounded
  -- Every write updates the graph inline.
  | inline
  -- A fresh document is refused once the set it sees holds this many.
  | refuse (n : Nat)
  deriving DecidableEq

-- `DeferredVectorIndexConfig::limit`: below zero unbounded, zero inline,
-- above zero a soft limit of that size.
def limitOf (pendingLimit : Int) : Limit :=
  -- A negative number has no natural-number reading: no limit.
  if pendingLimit < 0 then .unbounded
  -- Zero means inline.
  else if pendingLimit = 0 then .inline
  -- Anything else is the size of the soft limit.
  else .refuse pendingLimit.toNat

-- Where one write lands (`deferred::Landing`).
inductive Landing where
  -- A pending entry for the drain.
  | defer
  -- The graph, in the writing transaction.
  | inline
  -- Nowhere: the statement fails with the limit's refusal.
  | refuse
  deriving DecidableEq

-- `VectorIndex::landing` for an index with a `deferred` object: `seen` is the
-- count the write's scan returned, `holds` whether its document already has an
-- entry.
def landing (limit : Limit) (seen : Nat) (holds : Bool) : Landing :=
  match limit with
  -- No limit: always defer.
  | .unbounded => .defer
  -- Zero: always inline.
  | .inline => .inline
  -- A soft limit: room below it, or a replacement, defers; otherwise refuse.
  | .refuse n => if seen < n || holds then .defer else .refuse

-- Promise: a negative pendingLimit never refuses a write.
theorem negative_never_refuses (p : Int) (seen : Nat) (holds : Bool) (h : p < 0) :
    landing (limitOf p) seen holds ≠ .refuse := by
  -- The first branch of `limitOf` is taken, and `.unbounded` defers.
  simp [limitOf, h, landing]

-- Promise: a zero pendingLimit writes every write inline.
theorem zero_inlines (seen : Nat) (holds : Bool) : landing (limitOf 0) seen holds = .inline := by
  -- Zero is not negative and is zero, so `limitOf` gives `.inline`.
  simp [limitOf, landing]

-- Promise: under a soft limit a document that already has an entry is never refused.
theorem replacement_defers (n seen : Nat) : landing (.refuse n) seen true = .defer := by
  -- The `holds` disjunct is true.
  simp [landing]

-- Promise: a fresh document is refused once the set it sees holds the limit.
theorem fresh_at_limit_refused (n seen : Nat) (h : n ≤ seen) :
    landing (.refuse n) seen false = .refuse := by
  -- `seen < n` is false and `holds` is false.
  have hlt : ¬ seen < n := by omega
  simp [landing, hlt]

-- Promise: a fresh document below the limit defers.
theorem fresh_below_limit_defers (n seen : Nat) (h : seen < n) :
    landing (.refuse n) seen false = .defer := by
  -- `seen < n` holds.
  simp [landing, h]

-- Promise: a positive pendingLimit is a soft limit of exactly that size.
theorem positive_is_soft_limit (p : Int) (h : 0 < p) : limitOf p = .refuse p.toNat := by
  -- Neither the negative nor the zero branch applies.
  have hneg : ¬ p < 0 := by omega
  have hzero : p ≠ 0 := by omega
  simp [limitOf, hneg, hzero]

-- `VectorIndex::landing` for a write that may be a peer's: a replicated write
-- (a merge, `IndexManager::for_replicated_writes`) skips the soft limit, which
-- bounds this node's own writers only; any other range decides as before.
def landingFor (replicated : Bool) (limit : Limit) (seen : Nat) (holds : Bool) : Landing :=
  match replicated, limit with
  -- A merge under a soft limit always defers: it lands with its entry.
  | true, .refuse _ => .defer
  -- Everything else is the local rule.
  | _, _ => landing limit seen holds

-- Promise: a replicated write is never refused, however full the set it sees.
theorem replicated_never_refused (limit : Limit) (seen : Nat) (holds : Bool) :
    landingFor true limit seen holds ≠ .refuse := by
  -- Unbounded defers, inline writes inline, a soft limit is skipped.
  cases limit <;> simp [landingFor, landing]

-- Promise: a local write decides exactly as the local rule does.
theorem local_write_unchanged (limit : Limit) (seen : Nat) (holds : Bool) :
    landingFor false limit seen holds = landing limit seen holds := by
  -- The replicated branch does not apply.
  cases limit <;> rfl

-- Promise (of a defect): held to the local rule, a peer's change to a
-- document with no entry is refused once the set is full, so the receiver
-- never takes it. The merge path must not apply the limit.
theorem merge_held_to_limit_is_refused (n : Nat) :
    landing (.refuse n) n false = .refuse := by
  -- The set seen holds the limit and the document has no entry.
  exact fresh_at_limit_refused n n (Nat.le_refl n)

-- `count_pending_up_to`: the scan stops once it has counted `n` entries.
def countUpTo (n total : Nat) : Nat := min total n

-- Promise: stopping the scan at the limit decides exactly what a full count would.
theorem capped_count_decides_the_same (n total : Nat) (holds : Bool) :
    landing (.refuse n) (countUpTo n total) holds = landing (.refuse n) total holds := by
  -- `min total n < n` holds exactly when `total < n` does.
  have key : (min total n < n) = (total < n) := by
    apply propext
    constructor <;> intro h <;> omega
  simp [landing, countUpTo, key]

-- What one transaction has written, as the admission scan sees it: the
-- stored entries of its snapshot, its finished statements' entries, and its
-- running statement's entries. Admission adds only fresh documents, so the
-- three lists hold distinct documents and the count is their total length.
structure View where
  -- Entries committed when the transaction began.
  stored : List Nat
  -- Entries of the transaction's finished statements.
  done : List Nat
  -- Entries of the running statement.
  stmt : List Nat

-- The count the admission scan reads in this view.
def seen (v : View) : Nat := v.stored.length + v.done.length + v.stmt.length

-- The running statement writes the fresh document `d`.
def write (v : View) (d : Nat) : View := { v with stmt := d :: v.stmt }

-- The running statement fails: back to its savepoint.
def rollBack (v : View) : View := { v with stmt := [] }

-- `write` never touches the stored or finished entries, whatever it adds.
theorem writes_keep_the_rest (w : View) (es : List Nat) :
    (es.foldl write w).stored = w.stored ∧ (es.foldl write w).done = w.done := by
  -- One write at a time, by induction on what the statement writes.
  induction es generalizing w with
  -- Nothing written: nothing changed.
  | nil => exact ⟨rfl, rfl⟩
  -- One more write keeps both, and so do the rest.
  | cons e es ih => exact ih (write w e)

-- Promise: a statement that writes and then rolls back leaves the count where
-- it was when the statement began, however many entries it wrote.
theorem rollback_restores_the_count (v : View) (ds : List Nat) (h : v.stmt = []) :
    seen (rollBack (ds.foldl write v)) = seen v := by
  -- Rolling back clears exactly the running statement, which started empty.
  have keep := writes_keep_the_rest v ds
  simp [seen, rollBack, h, keep.1, keep.2]

-- The store after transaction `v` ends: a commit adds its writes.
def afterCommit (v : View) : List Nat := v.done ++ v.stored

-- The store after transaction `v` ends: an abort or a crash adds nothing.
def afterAbort (v : View) : List Nat := v.stored

-- Promise: an abort or a crash leaves the stored count exactly as it was.
theorem abort_leaves_no_count (v : View) : (afterAbort v).length = v.stored.length := by
  -- Nothing of the transaction reaches the store.
  rfl

-- Promise: a commit adds exactly the entries of its finished statements.
theorem commit_counts_its_writes (v : View) :
    (afterCommit v).length = v.stored.length + v.done.length := by
  -- The new store is the old one with the writes in front.
  simp [afterCommit, Nat.add_comm]

-- The earlier design: a counter beside the store. A fresh write adds one, and
-- the callback that would return it is registered in the running statement.
def externalReserve (reserved : Nat) : Nat := reserved + 1

-- A statement rollback drops the callbacks registered since its savepoint
-- without running them, so the counter is left as it is.
def externalRollBack (reserved : Nat) : Nat := reserved

-- Promise (of a defect): in the earlier design a refused or failed statement
-- leaves the counter one higher than the store, which never changed.
theorem external_rollback_leaks (reserved : Nat) :
    externalRollBack (externalReserve reserved) ≠ reserved := by
  -- `reserved + 1` is never `reserved`.
  simp [externalRollBack, externalReserve]

-- A vector index's maintenance mode, as the schema stores it.
inductive Maintenance where
  -- Apply writes to the graph in the writing transaction.
  | sync
  -- Record writes for the drain and include them in searches.
  | deferred
  deriving DecidableEq

-- `VectorIndexMaintenance::as_str`: the name in SDL and on the wire.
def maintenanceName : Maintenance → String
  -- The synchronous spelling.
  | .sync => "SYNC"
  -- The deferred spelling.
  | .deferred => "DEFERRED"

-- `VectorIndexMaintenance::from_name`: the mode a wire name selects.
def maintenanceOfName : String → Option Maintenance
  -- The empty name is Go's unset form, which is synchronous.
  | "" => some .sync
  -- The synchronous spelling.
  | "SYNC" => some .sync
  -- The deferred spelling.
  | "DEFERRED" => some .deferred
  -- Anything else is refused.
  | _ => none

-- Promise: every maintenance mode reads back from its stored name.
theorem maintenance_round_trips (mode : Maintenance) :
    maintenanceOfName (maintenanceName mode) = some mode := by
  -- Split on the two modes; each branch is the matching literal.
  cases mode <;> rfl

-- Promise: the empty name, Go's unset form, reads as synchronous.
theorem empty_name_is_sync : maintenanceOfName "" = some .sync := by
  -- The first branch matches.
  rfl

-- Whether a `deferred` object is legal with the chosen maintenance mode.
def deferredObjectAllowed (mode : Maintenance) (hasDeferred : Bool) : Bool :=
  -- No object is always legal; an object needs deferred maintenance.
  !hasDeferred || mode == .deferred

-- Promise: the deferred object is refused without deferred maintenance.
theorem deferred_object_requires_deferred :
    deferredObjectAllowed .sync true = false := by
  -- Sync mode makes the object illegal.
  rfl

-- Promise: the deferred object is accepted with deferred maintenance.
theorem deferred_object_allowed_when_deferred :
    deferredObjectAllowed .deferred true = true := by
  -- Deferred mode makes the object legal.
  rfl

end VectorPendingLimit
