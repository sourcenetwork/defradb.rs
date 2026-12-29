/-!
Combining windows adds their counts. Do not turn a very large count into a
negative count or let a wrapped value reach an average. This models
DB::aggregate_samples_into_windows in crates/database/db/src/downsample/aggregate.rs.
-/
namespace DownsampleCount

-- The stored count is a signed 64-bit integer, including both endpoints.
abbrev Fits (n : Int) := -9223372036854775808 ≤ n ∧ n ≤ 9223372036854775807

-- A checked addition gives either the actual count or a refusal.
def add (a b : Int) : Option Int :=
  -- Only return a number when storage can hold it.
  if Fits (a + b) then some (a + b) else none

-- Every successful step keeps the exact count and fits the storage field.
theorem exact (a b n : Int) : add a b = some n ↔ n = a + b ∧ Fits n := by
  -- Expose the check inside the addition.
  unfold add
  -- Consider each possible answer to the range check.
  split
  -- A successful add returns the mathematical total with its range proof.
  · rename_i fits
    -- Prove both directions of the promise.
    constructor
    · intro h -- Suppose the addition returned n.
      cases h -- The returned n is the sum itself.
      exact ⟨rfl, fits⟩ -- We also know it fits.
    · rintro ⟨rfl, _⟩ -- Conversely, take n to be the sum.
      rfl -- This branch returns exactly that value.
  -- A failed add can neither return a number nor equal a fitting total.
  · rename_i outside
    -- Neither side of the promise can happen.
    constructor
    · intro h -- Suppose a refusal produced n.
      cases h -- No number can be a refusal.
    · rintro ⟨rfl, fits⟩ -- Suppose instead the sum fit.
      exact False.elim (outside fits) -- That contradicts the failed check.

-- A failure occurs exactly when the true total lies outside either bound.
theorem refuses (a b : Int) : add a b = none ↔ ¬ Fits (a + b) := by
  -- An in-range count has a value, an out-of-range count has none.
  simp [add]

-- No run of successful additions can lose a contribution before averaging.
theorem total (counts : List Int) (start n : Int)
    -- If every step succeeded, n includes the starting value and every count.
    (accepted : counts.foldlM add start = some n) : n = start + counts.sum := by
  -- Start at the first count; the remaining list is shorter by one.
  induction counts generalizing start with
  -- With no new counts, the starting value remains.
  | nil => simpa [eq_comm] using accepted
  -- Otherwise handle the next contribution before the rest.
  | cons count rest ih =>
    -- A failed addition cannot be followed by a successful result.
    cases h : add start count with
    | none => simp [List.foldlM_cons, h] at accepted -- This contradicts success.
    | some next => -- Carry the new total into the remaining additions.
      -- The remaining counts start from the exact intermediate total.
      have step := (exact start count next).mp h
      -- Having accepted the whole list means we also accepted the rest.
      have tail : rest.foldlM add next = some n := by simpa [List.foldlM_cons, h] using accepted
      -- Regroup the additions without changing the total.
      rw [ih next tail, step.1, List.sum_cons, Int.add_assoc]

-- This completes the count guarantees.
end DownsampleCount
