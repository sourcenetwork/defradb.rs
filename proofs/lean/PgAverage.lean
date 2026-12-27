-- A mean may fit even when adding its inputs in their original type does not.
-- Integers are added in a wider exact type; floating means separate large and small terms.
-- Rust: crates/database/pg-compat/src/handler/having/average.rs Average::add, Average::value.
import Lean.Elab.Tactic.Omega -- Linear integer bounds need no floating approximation.
namespace PgAverage -- Keep average-specific laws separate from SUM.
-- Every signed 64-bit value is between these inclusive bounds.
def low : Int := -9223372036854775808 -- The smallest input integer.
def high : Int := 9223372036854775807 -- The largest input integer.
-- Exact sums of at most Int64::MAX inputs fit inside the signed 128-bit accumulator.
theorem wide_sum_fits (n sum : Int) (count : 0 ≤ n ∧ n ≤ high)
    (bounds : n * low ≤ sum ∧ sum ≤ n * high) :
    -170141183460469231731687303715884105728 ≤ sum ∧
    sum ≤ 170141183460469231731687303715884105727 := by
  simp [low, high] at * -- Replace named limits by their exact integer values.
  omega -- Multiplication by these fixed constants leaves linear constraints.
-- Appending one bounded integer preserves the exact running-sum envelope.
theorem append_bounds (n sum value : Int) (before : n * low ≤ sum ∧ sum ≤ n * high)
    (input : low ≤ value ∧ value ≤ high) :
    (n + 1) * low ≤ sum + value ∧ sum + value ≤ (n + 1) * high := by
  simp [low, high] at * -- Use the concrete input bounds on both sides.
  omega -- Add the new input's bounds to the previous sum's bounds.
-- Opposite integer endpoints cancel exactly before the Float8 conversion.
theorem opposite_cancellation : high + low = -1 := by
  decide -- Their exact two-row mean is negative one half, not zero.
-- Equal endpoints require no narrow intermediate sum to express their mean.
theorem repeated_endpoint (value : Int) : value + value = 2 * value := by
  omega -- Division by the two-row count therefore returns the endpoint.
-- The two buckets of ScaledSum::add use different units.
def scale : Int := 18446744073709551616 -- Two to the power of 64.
-- A large term scaled down by this factor fits even when repeated to the row limit.
theorem scaled_sum_bounds (n total bound value : Int)
    (before : -n * bound ≤ total ∧ total ≤ n * bound)
    (input : -bound ≤ value ∧ value ≤ bound) :
    -(n + 1) * bound ≤ total + value ∧ total + value ≤ (n + 1) * bound := by
  rw [Int.neg_mul, Int.add_mul, Int.one_mul] -- One more term adds one more bound.
  rw [Int.neg_mul] at before -- Write both lower bounds with the minus outside.
  omega -- Add the two intervals.
-- The largest possible count is less than the scale reserved for it.
theorem count_fits_scale : high < scale := by
  decide -- The largest signed row count is below two to the power of 64.
-- Cancelled large terms leave the small bucket intact.
theorem residual_survives (large small : Int) :
    (large + -large) * scale + small = small := by
  rw [Int.add_right_neg, Int.zero_mul, Int.zero_add] -- The two large terms cancel before the small one is added.
-- When restoring the scale first would overflow, divide both buckets first.
theorem divide_first (large small count : Int) :
    (large * scale + small) * count = large * count * scale + small * count := by
  rw [Int.add_mul, Int.mul_assoc large, Int.mul_comm scale count, ← Int.mul_assoc large] -- The same common denominator applies to both terms.
end PgAverage -- These are exact arithmetic laws, not an IEEE rounding-error proof.
