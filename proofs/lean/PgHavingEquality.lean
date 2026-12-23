/-
A SQL client compares an already computed numeric aggregate with a target.
Equality keeps the group only when those values are the same. Inequality
keeps it when they differ. The proof is about the decision after evaluation,
not about how `AVG` rounds a result or how bits encode it.

Rust: `crates/database/pg-compat/src/handler/query_aggregate.rs`,
`evaluate_single_having`.
-/

import FloatEquality

namespace PgHavingEquality

-- Reuse the existing numeric abstraction: only sameness and distance matter.
open FloatEquality

/-- Exact inequality keeps distinct computed values. -/
def exactNe (aggregate target : Value) : Prop := aggregate ≠ target

/-- The old inequality required a difference strictly greater than epsilon. -/
def epsilonNe (aggregate target eps : Value) : Prop :=
  eps < (if aggregate <= target then target - aggregate else aggregate - target)

/-- Equality and inequality place every computed value in exactly one result. -/
theorem exact_partition (aggregate target : Value) :
    (exactEq aggregate target ∨ exactNe aggregate target) ∧
      ¬ (exactEq aggregate target ∧ exactNe aggregate target) := by
  -- Decide whether the computed value equals the target.
  by_cases same : aggregate = target
  -- An equal value goes in the equality result, not the inequality result.
  · simp [exactEq, exactNe, same]
  -- A different value goes in the inequality result, not the equality result.
  · simp [exactEq, exactNe, same]

/-- The old pair puts a nearby different value in the wrong result. -/
theorem epsilon_swaps_nearby_value :
    exactNe 1 0 ∧ epsilonEq 1 0 2 ∧ ¬ epsilonNe 1 0 2 := by
  -- A distance of one is nonzero but smaller than the tolerance of two.
  simp [exactNe, epsilonEq, epsilonNe]

/-- The old pair puts a value one epsilon away in neither result. -/
theorem epsilon_omits_boundary_value :
    ¬ epsilonEq 2 0 2 ∧ ¬ epsilonNe 2 0 2 := by
  -- A distance of two is neither strictly below nor strictly above two.
  simp [epsilonEq, epsilonNe]

end PgHavingEquality

#print axioms PgHavingEquality.exact_partition
#print axioms PgHavingEquality.epsilon_swaps_nearby_value
#print axioms PgHavingEquality.epsilon_omits_boundary_value
