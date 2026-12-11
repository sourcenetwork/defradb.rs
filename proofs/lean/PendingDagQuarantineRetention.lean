/-!
# PendingDagQuarantineRetention: make room without moving the wrong evidence

A rejected root can leave evidence. Before writing it, the receiver credits
any previous row for the same root and drops the oldest of the other rows
until the incoming footprint fits. A footprint includes the key and value.
Removing the last claim can return a slot, but only if the slot still names
that root. Re-pushing already-paid evidence may restore a missing owner
marker, but it cannot use a marker belonging to another root.

Rust anchors: `make_quarantine_room` and `register` in `pending_store/store.rs`
and `free_if_owned` and `validate_evidence_owner` in `pending_store/slots.rs`
under `crates/database/p2p/src/sync/`.
The list represents other rows in eviction order; the replaced row is not a
candidate. A return of `none` means not even an empty list makes room.
-/

namespace PendingDagQuarantineRetention

-- Fit the incoming row alongside a list of other stored footprints.
def fits (count bytes incoming : Nat) (rows : List Nat) : Prop :=
  rows.length + 1 ≤ count ∧ rows.sum + incoming ≤ bytes

-- Remove the oldest row first, and stop as soon as both limits are met.
def makeRoom (count bytes incoming : Nat) : List Nat → Option (List Nat)
  | [] => if 1 ≤ count ∧ incoming ≤ bytes then some [] else none
  | size :: newer =>
      if (size :: newer).length + 1 ≤ count ∧ (size :: newer).sum + incoming ≤ bytes
      then some (size :: newer)
      else makeRoom count bytes incoming newer

-- Promise: the remaining rows and the new one fit, and only an oldest prefix
-- was removed. Thus the procedure cannot pick a newer row over an older one.
theorem makeRoom_fits (count bytes incoming : Nat) (rows kept : List Nat)
    (result : makeRoom count bytes incoming rows = some kept) :
    fits count bytes incoming kept ∧ ∃ dropped, rows = dropped ++ kept := by
  -- Check the empty store and each possible oldest row separately.
  induction rows with
  | nil =>
    simp only [makeRoom] at result
    split at result
    next h =>
      cases result
      exact ⟨by simpa [fits] using h, [], rfl⟩
    next => contradiction
  | cons size newer ih =>
    simp only [makeRoom] at result
    split at result
    next h =>
      -- No deletion is needed when the incoming row already fits.
      cases result
      exact ⟨h, [], rfl⟩
    next =>
      -- The oldest row joins the prefix removed from the remaining list.
      obtain ⟨bounded, dropped, h⟩ := ih result
      exact ⟨bounded, size :: dropped, congrArg (size :: ·) h⟩

-- Releasing a slot checks the current owner, not the old claim's slot number.
def freeIfOwned (root : Nat) (owner : Option Nat) : Option Nat :=
  if owner = some root then none else owner

-- Promise: a delayed removal cannot free a slot reused by another root.
theorem keeps_new_owner (root other : Nat) (different : other ≠ root) :
    freeIfOwned root (some other) = some other := by
  simp [freeIfOwned, different]

-- Validate the current owner even when the registration will use another
-- slot. Restore a missing marker only if this registration uses the slot.
inductive EvidenceSlotDecision where
  | refuse
  | unchanged
  | restore

def evidenceSlotDecision (root : Nat) (usesSlot : Bool) : Option Nat → EvidenceSlotDecision
  | none => if usesSlot then .restore else .unchanged
  | some owner => if owner = root then .unchanged else .refuse

def evidenceSlotOwnerAfter (root : Nat) (usesSlot : Bool) (owner : Option Nat) : Option Nat :=
  match evidenceSlotDecision root usesSlot owner with
  | .restore => some root
  | _ => owner

theorem evidence_slot_admissible (root : Nat) (usesSlot : Bool) (owner : Option Nat) :
    evidenceSlotDecision root usesSlot owner ≠ .refuse ↔
      owner = none ∨ owner = some root := by
  cases owner with
  | none => cases usesSlot <;> simp [evidenceSlotDecision]
  | some current =>
    by_cases same : current = root <;> simp [evidenceSlotDecision, same]

theorem evidence_slot_reuses_without_write (root : Nat) (usesSlot : Bool) :
    evidenceSlotDecision root usesSlot (some root) = .unchanged := by
  simp [evidenceSlotDecision]

theorem evidence_slot_repairs_missing (root : Nat) (usesSlot : Bool) :
    evidenceSlotOwnerAfter root usesSlot none = (if usesSlot then some root else none) := by
  cases usesSlot <;> simp [evidenceSlotDecision, evidenceSlotOwnerAfter]

theorem evidence_slot_keeps_other_owner
    (root other : Nat) (usesSlot : Bool) (different : other ≠ root) :
    evidenceSlotDecision root usesSlot (some other) = .refuse ∧
      evidenceSlotOwnerAfter root usesSlot (some other) = some other := by
  simp [evidenceSlotDecision, evidenceSlotOwnerAfter, different]

end PendingDagQuarantineRetention
