-- Vera can refuse a create whose row and unique reservation already exist.
-- The cleanup spends the refusal only for the short ID named on it. Changes
-- the creator staged for the document and never sent go with the refused row,
-- and also when that row is already gone. A create Vera holds after all, for
-- its creator, loses nothing.
-- Correspondence: DB::purge_refused_create and purge_refused_pass in
-- access/refused_create.rs; ExternalDocumentAcp::refused_create_landed.
namespace RefusedCreateCleanup

-- A reservation names its owner, or is free.
abbrev Reservation := Option Nat

-- The same decision applies to the row and its unique reservation.
def release (refused : Nat) (owner : Reservation) : Reservation :=
  if owner = some refused then none else owner

-- A refusal releases the reservations held by its own create.
theorem release_own (refused : Nat) : release refused (some refused) = none := by
  simp [release]

-- Replaying a refusal leaves a free reservation free.
theorem release_twice (refused : Nat) (owner : Reservation) :
    release refused (release refused owner) = release refused owner := by
  by_cases h : owner = some refused <;> simp [release, h]

-- A refusal cannot release a reservation held by a replacement.
theorem release_other (refused replacement : Nat) (different : replacement ≠ refused) :
    release refused (some replacement) = some replacement := by
  simp [release, different]

-- Whether the cleanup drops the changes staged for the refused create and
-- never sent: yes when no row holds the ID or the refused row does, no when
-- a replacement holds it.
def dropUnsent (refused : Nat) (owner : Reservation) : Bool :=
  match owner with
  | none => true
  | some holder => decide (holder = refused)

-- With the refused row already removed, its unsent changes are dropped.
theorem drop_when_row_gone (refused : Nat) : dropUnsent refused none = true := rfl

-- With the refused row still there, its unsent changes go with it.
theorem drop_with_own_row (refused : Nat) : dropUnsent refused (some refused) = true := by
  simp [dropUnsent]

-- A replacement keeps what is staged for its document.
theorem keep_for_replacement (refused replacement : Nat) (different : replacement ≠ refused) :
    dropUnsent refused (some replacement) = false := by
  simp [dropUnsent, different]

-- One cleanup of a recorded refusal: what holds the ID afterwards, and
-- whether the unsent changes were dropped. `landed` says Vera holds the
-- create for its creator. The registration is cleared either way.
def cleanup (landed : Bool) (refused : Nat) (owner : Reservation) : Reservation × Bool :=
  if landed then (owner, false) else (release refused owner, dropUnsent refused owner)

-- A create Vera holds keeps its row and what is staged for it.
theorem cleanup_keeps_a_landed_create (refused : Nat) (owner : Reservation) :
    cleanup true refused owner = (owner, false) := by
  simp [cleanup]

-- A refusal whose row is already gone leaves no row and no unsent change.
theorem cleanup_leaves_no_orphans (refused : Nat) :
    cleanup false refused none = (none, true) := by
  simp [cleanup, release, dropUnsent]

-- A refusal that stands frees the ID its own create holds and drops its changes.
theorem cleanup_releases_the_refused_create (refused : Nat) :
    cleanup false refused (some refused) = (none, true) := by
  simp [cleanup, release, dropUnsent]

end RefusedCreateCleanup
