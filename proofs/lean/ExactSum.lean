-- Bring in lists, integer arithmetic, and the standard proof tools.
import Std

/-!
# ExactSum: checked integer accumulation, including nested SUM

`crates/engine/query/src/plan/aggregate/sum.rs` (`SumTotal::offer_as`,
`SumTotal::offer_int`, `SumTotal::to_json`) extends i64 operands to i128,
checks each addition there, and checks i64 only when rendering the result.
We identify `Empty` with zero (its integer rendering) and model only the
integer rendering; overflow and non-integer renderings are `none`.

`crates/engine/query/src/plan/groupby/rendering.rs`
(`GroupByNode::compute_inline_aggregate`) uses this accumulator for inline
SUM; `SumOp::accumulate_from_group` in
`crates/engine/query/src/plan/aggregate/sum.rs` reads the resulting numbers.
The nested theorem assumes integer arithmetic at both levels, i64 inputs and
rendered child subtotals, checked i128 prefixes at each level, and an i64
final total. It does not claim exactness after a float fallback or for floats.
`proofs/tla/ExactSumPrecision.tla` checks which producer supplies a GROUP
value's type. When one SUM names several sources,
`QueryRunner::compute_relation_aggregates` in
`crates/engine/query/src/runner/query/relation_aggregate.rs` looks at their
types first. The last theorem checks that even an empty floating source
makes every operand use the floating fold; `proofs/tla/MixedSumPrecision.tla`
shows what goes wrong when the choice is delayed.

Run from `proofs/lean`: `lake build -R ExactSum`.
-/
-- Keep the model's names separate from the database's other proofs.
namespace ExactSum

-- Count the bits available for the value apart from its sign.
def fits (magnitudeBits : Nat) (n : Int) : Prop :=
  -(2 ^ magnitudeBits) ≤ n ∧ n < 2 ^ magnitudeBits  -- Include the negative end, but not the positive end.

-- The computer can decide whether a number lies between these two ends.
instance (bits : Nat) (n : Int) : Decidable (fits bits n) :=
  inferInstanceAs (Decidable (_ ≤ n ∧ n < _))  -- Use the ordinary checks for the two comparisons.

-- Add values one at a time without letting the total leave its signed range.
def accumulate (bits : Nat) (total : Int) : List Int → Option Int
  | [] => some total  -- With no values left, return the running total.
  | x :: xs => if fits bits (total + x) then accumulate bits (total + x) xs else none  -- Overflow ends the sum.

-- Say which lists we can add without losing an input or an intermediate total.
def safeOffers (total : Int) : List Int → Prop
  | [] => True  -- There is nothing left to go wrong.
  | x :: xs => fits 63 x ∧ fits 127 (total + x) ∧ safeOffers (total + x) xs  -- Check the input, new total, and rest.

-- A successful wide total can become a JSON integer only when it fits i64.
def renderInt : Option Int → Option Int
  | some n => if fits 63 n then some n else none  -- A wider result is not an integer in this model.
  | none => none  -- A failed wide sum cannot render an integer.

-- Use the wide accumulator first and check the output's smaller range once.
def intSum (xs : List Int) : Option Int := renderInt (accumulate 127 0 xs)

-- Promise: every safe checked addition agrees with ordinary unbounded addition.
theorem checked_accumulate_exact (xs : List Int) (start : Int)
    (safe : safeOffers start xs) : accumulate 127 start xs = some (start + xs.sum) := by
  induction xs generalizing start with  -- Prove the empty case and then one extra offer.
  | nil => simp [accumulate]  -- Nothing is added to the starting total.
  | cons x xs ih =>
    obtain ⟨_, step, rest⟩ := safe  -- The first addition and the remaining offers are both safe.
    simp [accumulate, step, ih (start + x) rest, List.sum_cons, Int.add_assoc]  -- Add the first value, then use the promise for the rest.

-- Promise: if that exact total fits i64, the JSON integer is exactly the ordinary sum.
theorem render_int_sum (xs : List Int) (safe : safeOffers 0 xs)
    (final : fits 63 xs.sum) : intSum xs = some xs.sum := by
  simp [intSum, checked_accumulate_exact xs 0 safe, renderInt, final]  -- Start at zero, then apply the final range check.

-- Promise: every safe group renders its own exact total, so the parent reads those same totals.
private theorem render_child_sums (groups : List (List Int))
    (children : ∀ xs ∈ groups, safeOffers 0 xs ∧ fits 63 xs.sum) :
    groups.mapM intSum = some (groups.map List.sum) := by
  induction groups with  -- Check no groups first, then one group followed by others.
  | nil => rfl  -- No groups means no subtotals to render.
  | cons xs rest ih =>
    have hx := children xs (by simp)  -- Apply the safety promise to the first group.
    have hr : ∀ ys ∈ rest, safeOffers 0 ys ∧ fits 63 ys.sum :=
      fun ys h => children ys (by simp [h])  -- The promise also covers each remaining group.
    simp [List.mapM_cons, render_int_sum xs hx.1 hx.2, ih hr]  -- Render the first group and use the promise for the rest.

-- Promise: adding two lists together gives the same result as summing their joined list.
private theorem int_sum_append (xs ys : List Int) : (xs ++ ys).sum = xs.sum + ys.sum := by
  induction xs with  -- Remove one value at a time from the first list.
  | nil => simp  -- The empty first list adds zero.
  | cons x xs ih => simp [List.sum_cons, ih, Int.add_assoc]  -- Either way, add the same first value.

-- Promise: the sum of all subtotals equals the sum of all values without grouping.
private theorem sum_of_groups (groups : List (List Int)) :
    (groups.map List.sum).sum = groups.flatten.sum := by
  induction groups with  -- Remove one group at a time.
  | nil => rfl  -- No groups means no values.
  | cons xs rest ih => simp [List.sum_cons, int_sum_append, ih]  -- Combine the first subtotal with the remaining ones.

/-- Each child crosses the JSON boundary as an i64; the outer SUM is then
    exactly the sum of all original operands. -/
theorem render_nested_int_sum (groups : List (List Int))
    (children : ∀ xs ∈ groups, safeOffers 0 xs ∧ fits 63 xs.sum)
    (outer : safeOffers 0 (groups.map List.sum)) (final : fits 63 groups.flatten.sum) :
    (groups.mapM intSum).bind intSum = some groups.flatten.sum := by
  rw [render_child_sums groups children]  -- Replace the rendered children with their exact totals.
  change intSum (groups.map List.sum) = some groups.flatten.sum  -- The outer sum now reads those totals.
  rw [render_int_sum _ outer (sum_of_groups groups ▸ final), sum_of_groups]  -- Both totals are the sum of all original values.

/-- The first inexact f64 integer is still rendered as that integer. -/
theorem beyond_f64_integer_grid : intSum [2 ^ 53, 1] = some (2 ^ 53 + 1) := by decide

/-- Red: checking i64 on each offer discards a recoverable subtotal. -/
theorem early_i64_check_loses_cancellation :
    let max : Int := 2 ^ 63 - 1
    let xs := [max, 1, -1]
    intSum xs = some max ∧ renderInt (accumulate 63 0 xs) = none := by decide

-- A source carries its declaration (`true` for floating point) and its operands.
-- Decide from declarations alone, without reading any of the operands.
private def usesFloatingSum : List (Bool × List α) → Bool
  | [] => false  -- No floating declarations were found.
  | source :: rest => source.1 || usesFloatingSum rest  -- Any floating declaration is enough.

-- Choose an add operation once, then offer the prepared operands in query order.
-- Float32 preparation happens within each source and is not modeled here.
private def sumTargets (addInt addFloat : β → α → β) (initial : β)
    (targets : List (Bool × List α)) : β :=
  let add := if usesFloatingSum targets then addFloat else addInt  -- Decide before the first offer.
  (targets.flatMap Prod.snd).foldl add initial  -- Join the value lists in order and use that add throughout.

-- Promise: a declared float source, even one with no operands, makes every addition floating.
theorem sum_with_float_target (addInt addFloat : β → α → β) (initial : β)
    (targets : List (Bool × List α)) (values : List α) (present : (true, values) ∈ targets) :
    sumTargets addInt addFloat initial targets = (targets.flatMap Prod.snd).foldl addFloat initial := by
  have floatingMode : usesFloatingSum targets = true := by  -- First show what the planner chooses.
    induction targets with  -- Look for the declaration through the target list.
    | nil => simp at present  -- A target cannot appear in an empty list.
    | cons source rest ih =>
      simp only [List.mem_cons] at present  -- The declaration is at the head or in the rest.
      rcases present with rfl | present
      · rfl  -- The first target itself declares it.
      · simp [usesFloatingSum, ih present]  -- A declaration later in the list is enough too.
  simp [sumTargets, floatingMode]  -- Substitute that decision before folding any values.

end ExactSum
