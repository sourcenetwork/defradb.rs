-- Rust: crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_rollup_source_samples
-- Rust: crates/database/db/src/downsample/execute.rs process_source_doc_for_plan
namespace SparseRollup

-- The meter reports 5 in the first second and 9 in the fourth. There
-- is no row for the next second. Only a later closed child proves
-- that the first two-second window is ready; the clock alone cannot.

def advance (seen childEnd : Nat) := max seen childEnd -- latest child end observed for this series

-- A parent is covered exactly when this child or an earlier one reached its end.
theorem coverage (seen childEnd parentEnd : Nat) : -- compare two observations to one boundary
    parentEnd ≤ advance seen childEnd ↔ parentEnd ≤ seen ∨ parentEnd ≤ childEnd := by -- neither source loses progress
  unfold advance -- take the later of the two endpoints
  omega -- compare endpoints in both orders

def publish (seen parentEnd : Nat) (values : List Nat) := -- one nonempty parent at a time
  if values.isEmpty || decide (seen < parentEnd) then none -- no invented rows or early writes
  else some (values.length, values.sum) -- use only this parent's children for the aggregate

-- Wait if the last observed child has not yet reached the parent's end.
theorem waitForTail (seen parentEnd : Nat) (values : List Nat) (h : seen < parentEnd) : -- missing proof of closure
    publish seen parentEnd values = none := by -- even if local time is much later
  simp [publish, h] -- the observed end has not reached the boundary

-- A later child closes the gap without adding its own value to this parent.
theorem gap (seen parentEnd value : Nat) (h : parentEnd ≤ seen) : -- one child and a trailing gap
    publish seen parentEnd [value] = some (1, value) := by -- progress contributes no data of its own
  simp [publish, Nat.not_lt.mpr h] -- only the one local child is summed

-- An empty interval never produces a parent row.
theorem empty (seen parentEnd : Nat) : -- skipped parents have no child values at all
    publish seen parentEnd [] = none := by -- even if the series advanced past them
  simp [publish] -- no materialized zero row

end SparseRollup
