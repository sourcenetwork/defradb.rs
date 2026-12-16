-- A mean may fit even when adding its inputs in their original type does not.
-- Integers are added in a wider exact type; floating means use weighted terms.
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
-- Opposite-sign weighted terms cannot exceed the larger magnitude by addition.
theorem opposite_weighted_bounds (a b limit : Int) (positive : 0 ≤ a ∧ a ≤ limit)
    (negative : -limit ≤ b ∧ b ≤ 0) : -limit ≤ a + b ∧ a + b ≤ limit := by
  omega -- Scale each term before adding; never subtract opposite finite endpoints.
-- Normalized finite inputs lie within one unit of their shared magnitude scale.
theorem normalized_sum_bounds (n total value : Int) (before : -n ≤ total ∧ total ≤ n)
    (input : -1 ≤ value ∧ value ≤ 1) : -(n + 1) ≤ total + value ∧ total + value ≤ n + 1 := by
  omega -- The normalized total grows by at most one per input, not by the float limit.
end PgAverage -- These are exact arithmetic laws, not an IEEE rounding-error proof.
