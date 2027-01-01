/-!
A reader asks for rows above a limit. Rounding a large integer to a float
can make a row just above the limit look equal to it. The index must not
drop that row or admit a row on the wrong side of the limit.

Use a common scale for finite values. We assume rounding can land on a
representable bound but cannot cross it. At a tie the bound is integral
and in [-2^63, 2^63], so the matcher can compare both values as i128.

Rust: crates/engine/storage/src/index/matcher/mod.rs
`compare_integer_float`, `GtMatcher`, `LtMatcher`
-/
namespace MixedBound -- Model the comparison after converting the integer.

def classify (row bound : Int) : Ordering := -- Compare the two values without rounding.
  if row < bound then .lt else if bound < row then .gt else .eq -- Mathematical order.

def refineTie (rounded row bound : Int) : Ordering := -- Keep a strict result and check an apparent tie again.
  if rounded = bound then classify row bound else classify rounded bound -- Restore low bits only on ties.

-- Promise: If rounding cannot cross the limit, rechecking ties recovers the exact order.
theorem exactOrder (rounded row bound : Int) -- Keep the rounded and original row values.
    (below : rounded < bound → row < bound) (above : bound < rounded → bound < row) : -- Both strict results must be trustworthy.
    refineTie rounded row bound = classify row bound := by -- The matcher must agree with unrounded arithmetic.
  unfold refineTie classify -- A strict rounded order cannot cross the bound.
  repeat' first | split | rfl | omega -- Resolve ties using the original integer.

-- Promise: A floating row with an integer limit gets the reverse comparison without changing ties.
theorem reverseOrder (row bound : Int) : -- The same two values can trade places.
    (classify row bound).swap = classify bound row := by -- Reversing the result must match reversing the inputs.
  unfold classify -- Swapping operands reverses only strict comparisons.
  repeat' first | split | rfl | omega -- Equal stays equal.

-- Promise: A comparison with NaN never selects a row, even when the limit includes equality.
theorem unordered (inclusive : Bool) : -- Check strict and inclusive bounds.
    ((none : Option Ordering).map (fun ord => ord == .gt || (inclusive && ord == .eq))).getD false = false := by -- An unordered comparison supplies no result to accept.
  rfl -- A NaN comparison cannot satisfy either form of bound.

end MixedBound -- The comparison does not change equality or membership operators.
