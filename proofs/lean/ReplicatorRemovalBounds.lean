/-!
The story: a removal of a replicator may name a peer the node never knew.
Two pieces of state could grow for such a peer: the capability cache, which a
generation-0 prune visits, and the stored incarnation marker, which a full
removal writes.

What must never happen: a prune at generation 0 makes a cache entry that was
not there, or a full removal of a peer with no row and no marker writes
anything or answers any incarnation but 0. Either would leave one entry per
stranger forever.

Rust owners: crates/database/p2p/src/explicit_replay.rs
`ExplicitReplayCapabilityCache::retain_at` (the generation-0 branch) and
crates/engine/storage/src/stores/peerstore/removal.rs `RemoveReplicatorAttempt::run`
(the `removed.is_none() && !has_marker` branch of a full removal). The
ordering side, a removal task that outlives its caller, is modelled in
`proofs/tla/ReplicatorRemovalBounds.tla`. Its successful completion belongs to
crates/surfaces/p2p-adapter/src/pinc.rs `owned_persisted_removal`, so that
completion no longer depends on whether its caller still waits.
-/

namespace ReplicatorRemovalBounds

-- One peer's cache entry: the collections whose capabilities it keeps.
abbrev Entry := List Nat

-- Prune one peer's entry at `generation`, keeping only `remaining`. At
-- generation 0 a missing entry stays missing; a later generation makes an
-- empty entry first, so it can remember its watermark.
def retainAt (entry : Option Entry) (remaining : List Nat) (generation : Nat) : Option Entry :=
  match generation, entry with
  -- Generation 0 and no entry: nothing is made.
  | 0, none => none
  -- Any other case: the entry (or a fresh empty one) keeps only `remaining`.
  | _, e => some ((e.getD []).filter (fun c => decide (c ∈ remaining)))

-- A generation-0 prune of a peer with no entry leaves it with no entry.
theorem zero_never_creates (remaining : List Nat) :
    retainAt none remaining 0 = none := rfl

-- A generation-0 prune of an existing entry still clears what is not kept.
theorem zero_clears_existing (entry remaining : List Nat) :
    retainAt (some entry) remaining 0 =
      some (entry.filter (fun c => decide (c ∈ remaining))) := rfl

-- A generation-0 prune has an entry afterwards exactly when it had one before.
theorem zero_keeps_presence (entry : Option Entry) (remaining : List Nat) :
    (retainAt entry remaining 0).isSome = entry.isSome := by
  cases entry <;> rfl

-- One peer's stored state: its row and its incarnation marker, either absent.
structure Stored where
  -- The replicator row, if any (its bytes abstracted to a number).
  row : Option Nat
  -- The incarnation marker, if any.
  marker : Option Nat

-- A full removal at the allocated `incarnation`: a peer with neither a row
-- nor a marker is left as it is and answered 0; any other peer loses its row
-- and has its marker set to the new incarnation, which is answered.
def removeAll (s : Stored) (incarnation : Nat) : Stored × Nat :=
  if s.row.isNone && s.marker.isNone then (s, 0)
  else ({ row := none, marker := some incarnation }, incarnation)

-- A peer nobody configured is unchanged by a full removal.
theorem stranger_writes_nothing (incarnation : Nat) :
    (removeAll { row := none, marker := none } incarnation).1 = { row := none, marker := none } := rfl

-- A full removal of a peer nobody configured answers incarnation 0.
theorem stranger_answers_zero (incarnation : Nat) :
    (removeAll { row := none, marker := none } incarnation).2 = 0 := rfl

-- After a full removal the peer has no row, whatever it had before.
theorem full_removal_leaves_no_row (s : Stored) (incarnation : Nat) :
    (removeAll s incarnation).1.row = none := by
  unfold removeAll
  split
  · rename_i h
    simp [Bool.and_eq_true, Option.isNone_iff_eq_none] at h
    exact h.1
  · rfl

-- A full removal writes a marker only for a peer that had a row or a marker,
-- so the stored markers never outnumber the peers that were ever configured.
theorem marker_only_for_known (s : Stored) (incarnation : Nat)
    (h : (removeAll s incarnation).1.marker.isSome) :
    s.row.isSome ∨ s.marker.isSome := by
  unfold removeAll at h
  cases hr : s.row <;> cases hm : s.marker <;> simp_all

-- A successful live apply publishes from its owner, or from a still-present caller.
def completion (applied owned dropped : Bool) : Bool := applied && (owned || !dropped)

-- Owning the completion preserves exactly the live apply's success even after a drop.
theorem owned_completion_survives (applied dropped : Bool) :
    completion applied true dropped = applied := by
  cases applied <;> cases dropped <;> rfl

end ReplicatorRemovalBounds
