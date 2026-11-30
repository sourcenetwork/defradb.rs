/-!
# VectorPendingLimit: the three deferred vector-index limit behaviors

The story, in plain words. A deferred vector index may hold pending writes
until its drain applies them. Its `pendingLimit` decides which writes defer:
a negative limit never stops deferring, zero applies every write inline, and
a positive limit defers new documents until the pending count reaches the
limit, then refuses the next new document. A write replacing a document that
already has a pending entry is always allowed, because it adds no pending
document.

What must never happen: no-limit rejects a write, zero-limit leaves a pending
entry, a positive limit accepts a new document when the set is full, or a
deferred object is accepted without `maintenance: DEFERRED`.

Rust anchors: `crates/foundation/schema/src/vector_maintenance.rs`
`DeferredVectorIndexConfig::is_no_limit`, `updates_inline`, `limit`;
`crates/database/db/src/index/vector/index/deferred.rs`
`VectorIndex::pending_write`; `crates/foundation/schema/src/index.rs`
`VectorIndexDescription::creation_errors`.
-/

namespace VectorPendingLimit

-- What a pending-limit decision does to one write.
inductive Decision where
  -- Record the write in the pending set.
  | defer
  -- Apply the write to the graph in the writing transaction.
  | inline
  -- Refuse the write until the pending set has room.
  | reject
  deriving DecidableEq

-- `pending_write`: negative means no limit, zero means inline, positive means
-- defer until full; an existing pending document is always replaced.
def decide (limit : Int) (pending : Nat) (existing : Bool) : Decision :=
  -- A negative limit defers every write, even a new document beyond any count.
  if limit < 0 then .defer
  -- Zero skips the pending set entirely and writes the graph itself.
  else if limit = 0 then .inline
  -- A document already pending adds no new pending entry.
  else if existing then .defer
  -- A new document is refused when the pending count has reached the limit.
  else if (pending : Int) >= limit then .reject
  -- Otherwise the new document gets a pending entry.
  else .defer

-- Promise: a negative limit never rejects a write.
theorem negative_never_rejects (limit : Int) (pending : Nat) (existing : Bool)
    (h : limit < 0) : decide limit pending existing ≠ .reject := by
  -- The first branch of `decide` returns defer.
  simp [decide, h]

-- Promise: zero always updates the graph inline.
theorem zero_inlines (pending : Nat) (existing : Bool) : decide 0 pending existing = .inline := by
  -- The first branch fails and the zero branch returns inline.
  simp [decide]

-- Promise: with a positive limit, an existing pending document is replaced.
theorem positive_existing_defers (limit : Int) (pending : Nat) (h : 0 < limit) :
    decide limit pending true = .defer := by
  -- The negative and zero branches are impossible when the limit is positive.
  have hneg : ¬ limit < 0 := by omega
  have hzero : limit ≠ 0 := by omega
  -- The existing branch returns defer.
  simp [decide, hneg, hzero]

-- Promise: with a positive limit, a new document at the limit is refused.
theorem positive_new_rejects (limit : Int) (pending : Nat) (hpos : 0 < limit)
    (hfull : (pending : Int) >= limit) : decide limit pending false = .reject := by
  -- The negative, zero and existing branches are impossible.
  have hneg : ¬ limit < 0 := by omega
  have hzero : limit ≠ 0 := by omega
  -- The full branch returns reject.
  simp [decide, hneg, hzero, hfull]

-- Promise: with a positive limit, a new document below the limit defers.
theorem positive_new_defers (limit : Int) (pending : Nat) (hpos : 0 < limit)
    (hroom : (pending : Int) < limit) : decide limit pending false = .defer := by
  -- The negative, zero, existing and full branches are impossible.
  have hneg : ¬ limit < 0 := by omega
  have hzero : limit ≠ 0 := by omega
  have hnotfull : ¬ (pending : Int) >= limit := by omega
  -- The fall-through branch returns defer.
  simp [decide, hneg, hzero, hnotfull]

-- A vector index's maintenance mode, as the schema stores it.
inductive Maintenance where
  -- Apply writes to the graph in the writing transaction.
  | sync
  -- Record writes for the drain and include them in searches.
  | deferred
  deriving DecidableEq

-- The name used by SDL and the JSON wire form.
def maintenanceName : Maintenance → String
  -- The synchronous spelling.
  | .sync => "SYNC"
  -- The deferred spelling.
  | .deferred => "DEFERRED"

-- The mode a wire name selects.
def maintenanceOfName : String → Option Maintenance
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

-- Whether a `deferred` object is legal with the chosen maintenance mode.
def deferredObjectAllowed (mode : Maintenance) (hasDeferred : Bool) : Bool :=
  -- No object is always legal; an object needs deferred maintenance.
  !hasDeferred || mode = .deferred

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
