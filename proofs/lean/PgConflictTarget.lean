-- A target is a list of looked-up values, in SQL target order. A failed
-- lookup is none. The bridge builds the check and update from one filter.
-- Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert.
namespace PgConflictTarget

-- Accumulate every value or fail at the first missing member.
def collect : List (Option Nat) → Option (List Nat)
  | [] => some []
  | none :: _ => none
  | some x :: xs => (collect xs).map (x :: ·)

-- A successful traversal has neither skipped nor reordered a lookup.
theorem complete (xs : List (Option Nat)) (ys : List Nat) :
    collect xs = some ys ↔ xs = ys.map some := by
  induction xs generalizing ys with
  | nil => cases ys <;> simp [collect]
  | cons x xs ih =>
    -- A missing first value cannot match any result. Otherwise peel off
    -- the matching first result and apply the same rule to the tail.
    cases x <;> cases ys <;> simp [collect, ih, and_assoc]
    exact and_comm

-- Only a nonempty, completely resolved list can reach both operations.
def predicates (xs : List (Option Nat)) : Option (List Nat × List Nat) :=
  if xs.isEmpty then none else (collect xs).map (fun ys => (ys, ys))

theorem same_nonempty (xs : List (Option Nat)) (check update : List Nat)
    (h : predicates xs = some (check, update)) :
    check = update ∧ check ≠ [] ∧ xs = check.map some := by
  -- Reject a missing target before generating either predicate.
  unfold predicates at h
  split at h
  · contradiction
  · rename_i present
    cases found : collect xs with
    | none => simp [found] at h
    | some ys =>
      simp [found] at h
      obtain ⟨rfl, rfl⟩ := h
      have ordered := (complete xs _).mp found
      refine ⟨rfl, ?_, ordered⟩
      -- An empty output would mean there was no target to begin with.
      intro empty
      simp [ordered, empty] at present

end PgConflictTarget
