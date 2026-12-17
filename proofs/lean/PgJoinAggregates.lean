import Std

/-!
# PgJoinAggregates: grouped JOIN aggregates follow the matched paths

Who acts: the PostgreSQL compatibility layer walks every complete joined path
and feeds each aggregate the operand from that path. A missing operand is
SQL `NULL`.

What can happen: a missing value is counted as a value, a group with no values
reports zero for SUM/AVG/MIN/MAX, or AVG divides by the path count instead of
the non-null value count.

What must never happen: `COUNT(*)` disagrees with the number of matched paths,
`COUNT(column)` or a value aggregate counts a null, or a group with no
non-null operand reports a value instead of SQL `NULL`.

Rust owner: crates/database/pg-compat/src/handler/query_join.rs
`AggregateState::add`, `AggregateState::encode`, and `AggregateKind`.
The model uses exact integer sums and keeps AVG as an exact total/count pair;
the existing `ExactSum` and `AggregateExtremum` proofs cover numeric rendering.
-/
namespace PgJoinAggregates

-- One group's accumulator: total paths, non-null values, exact sum, and the
-- currently kept minimum and maximum.
structure Acc where
  paths : Nat
  nonNull : Nat
  sum : Int
  min : Option Int
  max : Option Int
  deriving Repr, DecidableEq

-- An accumulator that has seen no matched path.
def Acc.empty : Acc :=
  { paths := 0, nonNull := 0, sum := 0, min := none, max := none } -- The empty accumulator.

-- Keep the smaller of the kept minimum and a newly seen value.
def minNext : Option Int → Int → Option Int
  | none, value => some value -- The first value becomes the minimum.
  | some kept, value => some (min kept value) -- A later value can lower it.

-- Keep the larger of the kept maximum and a newly seen value.
def maxNext : Option Int → Int → Option Int
  | none, value => some value -- The first value becomes the maximum.
  | some kept, value => some (max kept value) -- A later value can raise it.

-- Offer one path's operand to the group accumulator.
def add (acc : Acc) : Option Int → Acc
  | none => -- A SQL NULL or missing matched operand.
      { acc with paths := acc.paths + 1 } -- The path is still counted; value aggregates are unchanged.
  | some value => -- A present operand.
      { paths := acc.paths + 1, -- COUNT(*) includes this path.
        nonNull := acc.nonNull + 1, -- COUNT(column) includes this value.
        sum := acc.sum + value, -- SUM includes this value exactly.
        min := minNext acc.min value, -- MIN considers this value.
        max := maxNext acc.max value } -- MAX considers this value.

-- Feed every path's operand to a fresh accumulator.
def addMany (values : List (Option Int)) : Acc :=
  values.foldl add Acc.empty -- Fold in path order from the empty state.

-- The generalized counting lemma used by `paths_count`.
private theorem add_paths (values : List (Option Int)) (acc : Acc) :
    (values.foldl add acc).paths = acc.paths + values.length := by
  induction values generalizing acc with -- Prove over the operand list from any starting state.
  | nil => simp -- No operands add no paths.
  | cons value rest ih => -- Split the first operand from the rest.
      cases value <;> simp [add, ih] <;> omega -- Both some and none count one path, reassociated.

-- Promise: COUNT(*) is exactly the number of matched paths.
theorem paths_count (values : List (Option Int)) :
    (addMany values).paths = values.length := by
  unfold addMany -- Open the fold over the paths.
  rw [add_paths values Acc.empty] -- Count one path per operand, including nulls.
  simp [Acc.empty] -- The fresh accumulator starts at zero.

-- The generalized non-null counting lemma used by `non_null_count`.
private theorem add_non_null (values : List (Option Int)) (acc : Acc) :
    (values.foldl add acc).nonNull = acc.nonNull + (values.filterMap id).length := by
  induction values generalizing acc with -- Prove over the operand list from any starting state.
  | nil => simp -- No operands add no non-null values.
  | cons value rest ih => -- Split the first operand from the rest.
      cases value <;> simp [add, ih] <;> omega -- Only some increments the value count.

-- Promise: COUNT(column) is exactly the number of non-null operands.
theorem non_null_count (values : List (Option Int)) :
    (addMany values).nonNull = (values.filterMap id).length := by
  unfold addMany -- Open the fold over the paths.
  rw [add_non_null values Acc.empty] -- Count only present values.
  simp [Acc.empty] -- The fresh accumulator starts at zero.

-- Promise: a null operand changes no value aggregate.
theorem null_keeps_value_state (acc : Acc) :
    let next := add acc none -- Add one null operand.
    next.nonNull = acc.nonNull ∧ next.sum = acc.sum ∧ -- COUNT(column) and SUM are unchanged.
      next.min = acc.min ∧ next.max = acc.max := by
  simp [add] -- The null branch only increments `paths`.

-- The inductive invariant for an all-null operand list.
private theorem fold_no_values (values : List (Option Int))
    (nonePresent : values.filterMap id = [])
    (acc : Acc)
    (clean : acc.nonNull = 0 ∧ acc.sum = 0 ∧ acc.min = none ∧ acc.max = none) :
    let next := values.foldl add acc -- Fold one step at a time.
    next.nonNull = 0 ∧ next.sum = 0 ∧ next.min = none ∧ next.max = none := by
  induction values generalizing acc with -- Visit every operand.
  | nil => exact clean -- Nothing left to fold.
  | cons value rest ih => -- Inspect the first operand.
      cases value with -- Only null operands can satisfy the no-values premise.
      | none =>
          have restNone : rest.filterMap id = [] := by simpa using nonePresent -- The tail is all null too.
          have nextClean : (add acc none).nonNull = 0 ∧ (add acc none).sum = 0 ∧
              (add acc none).min = none ∧ (add acc none).max = none := by
            simp [add, clean] -- Null changes only the path count.
          exact ih restNone (add acc none) nextClean -- Continue through the tail.
      | some value => simp at nonePresent -- A present value contradicts the premise.

-- Promise: a list with no values leaves every value aggregate absent.
theorem no_values_leave_empty (values : List (Option Int))
    (nonePresent : values.filterMap id = []) :
    let acc := addMany values -- Fold the all-null operand list.
    acc.nonNull = 0 ∧ acc.sum = 0 ∧ -- No value was counted or summed.
      acc.min = none ∧ acc.max = none := by
  unfold addMany -- Start from the fresh accumulator.
  exact fold_no_values values nonePresent Acc.empty (by simp [Acc.empty]) -- Use the invariant above.

-- The SQL SUM result: NULL until a non-null operand is seen.
def sumResult (acc : Acc) : Option Int :=
  if acc.nonNull = 0 then none else some acc.sum -- No non-null value means SQL NULL.

-- The value part of SQL AVG: NULL until a value is seen, otherwise exact sum/count.
def avgParts (acc : Acc) : Option (Int × Nat) :=
  if acc.nonNull = 0 then none else some (acc.sum, acc.nonNull) -- Divide by non-null count, not paths.

-- Promise: SUM is NULL exactly when the group has no non-null operand.
theorem sum_none_iff_no_values (values : List (Option Int)) :
    sumResult (addMany values) = none ↔ (values.filterMap id).length = 0 := by
  simp [sumResult, non_null_count] -- Rewrite COUNT(column) to the filtered list length.

-- Promise: AVG is NULL exactly when the group has no non-null operand.
theorem avg_none_iff_no_values (values : List (Option Int)) :
    avgParts (addMany values) = none ↔ (values.filterMap id).length = 0 := by
  simp [avgParts, non_null_count] -- Rewrite the denominator to the filtered list length.

-- Promise: AVG divides the exact sum by the non-null count, never the path count.
theorem avg_uses_non_null_count (values : List (Option Int))
    (present : (values.filterMap id).length ≠ 0) :
    avgParts (addMany values) = some ((addMany values).sum, (values.filterMap id).length) := by
  simp [avgParts, non_null_count, present] -- Substitute the non-null count into the pair.

-- A group with only null values reports SQL NULL for every value aggregate.
theorem all_null_group_reports_null :
    sumResult (addMany [none, none]) = none ∧
      avgParts (addMany [none, none]) = none ∧ -- No average without a value.
      (addMany [none, none]).min = none ∧ -- No minimum without a value.
      (addMany [none, none]).max = none := by
  decide -- The concrete all-null group is checked directly.

-- Red example: one path with a null operand is counted by COUNT(*), not COUNT(column).
theorem null_still_counts_one_path :
    (addMany [none]).paths = 1 ∧ (addMany [none]).nonNull = 0 := by
  decide -- The concrete single-path group shows both counts.

end PgJoinAggregates
