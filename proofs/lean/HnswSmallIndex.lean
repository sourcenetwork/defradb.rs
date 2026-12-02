/-
A small HNSW index reads each stored row. The reader skips deleted and
ineligible rows and keeps the best distances it has seen. Even if no graph
links reach a live eligible row, its distance still enters the comparison.
Rust: crates/database/db/src/index/vector/engine/flat.rs, search_prepared.
-/

namespace HnswSmallIndex

-- For a one-result query, keep the lowest distance, using none for no match.
def best (rows : List (Option Nat)) : Option Nat :=
  match rows with
  | [] => none -- No row means no eligible distance.
  | none :: rest => best rest -- Deleted and refused rows contribute nothing.
  | some d :: rest => some ((best rest).elim d (min d)) -- Keep the smaller distance.

-- Every eligible distance is at least the distance the reader returns.
theorem best_le_each (rows : List (Option Nat)) (d : Nat) (h : some d ∈ rows) :
    ∃ score, best rows = some score ∧ score ≤ d := by
  induction rows with -- Process one row, then use the promise for the remaining rows.
  | nil => simp at h -- An empty list cannot contain an eligible distance.
  | cons row rest ih =>
    rcases List.mem_cons.mp h with head | tail -- Locate the eligible distance.
    · subst row -- The distance was in the first row.
      cases hb : best rest with -- Check whether the remaining rows offer a better distance.
      | none => exact ⟨d, by simp [best, hb], Nat.le_refl d⟩
      | some b => exact ⟨min d b, by simp [best, hb], Nat.min_le_left d b⟩
    · obtain ⟨b, hb, le⟩ := ih tail -- The remaining rows contain the distance.
      cases row with -- An ineligible first row cannot change the answer.
      | none => exact ⟨b, by simp [best, hb], le⟩
      | some a => exact ⟨min a b, by simp [best, hb], Nat.le_trans (Nat.min_le_right a b) le⟩

-- A returned distance comes from a live, eligible row.
theorem best_is_eligible (rows : List (Option Nat)) (d : Nat)
    (h : best rows = some d) : some d ∈ rows := by
  induction rows with -- Trace the returned distance back to the row it came from.
  | nil => simp [best] at h -- An empty scan cannot return a distance.
  | cons row rest ih =>
    cases row with -- Only an eligible first row can contribute a distance.
    | none => exact List.mem_cons_of_mem _ (ih (by simpa [best] using h))
    | some a =>
      cases hb : best rest with -- Compare with the result from the remaining rows.
      | none =>
        simp [best, hb] at h -- The first row is the only candidate.
        subst d
        exact List.mem_cons_self _ _
      | some b =>
        by_cases le : a ≤ b -- Choose which row supplies the minimum.
        · simp [best, hb, Nat.min_eq_left le] at h
          subst d -- The first row wins.
          exact List.mem_cons_self _ _
        · simp [best, hb, Nat.min_eq_right (Nat.le_of_not_ge le)] at h
          subst d -- The winning row was in the rest.
          exact List.mem_cons_of_mem _ (ih hb)

end HnswSmallIndex
