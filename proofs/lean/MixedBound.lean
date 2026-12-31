-- Rust: storage/src/index/matcher/mod.rs compare_integer_float.
-- Use a common scale for finite values. Rounding an integer to binary64
-- cannot cross a representable bound; it can land on it. At such a tie
-- the bound is integral and in [-2^63, 2^63], so i128 represents it exactly.
namespace MixedBound -- Model the comparison after converting the integer.

def classify (row bound : Int) : Ordering :=
  if row < bound then .lt else if bound < row then .gt else .eq -- Mathematical order.

def refineTie (rounded row bound : Int) : Ordering :=
  if rounded = bound then classify row bound else classify rounded bound -- Restore low bits only on ties.

theorem exactOrder (rounded row bound : Int)
    (below : rounded < bound → row < bound) (above : bound < rounded → bound < row) :
    refineTie rounded row bound = classify row bound := by
  unfold refineTie classify -- A strict rounded order cannot cross the bound.
  repeat' first | split | rfl | omega -- Resolve ties using the original integer.

theorem reverseOrder (row bound : Int) :
    (classify row bound).swap = classify bound row := by
  unfold classify -- Swapping operands reverses only strict comparisons.
  repeat' first | split | rfl | omega -- Equal stays equal.

theorem unordered (inclusive : Bool) :
    ((none : Option Ordering).map (fun ord => ord == .gt || (inclusive && ord == .eq))).getD false = false := by
  rfl -- A NaN comparison cannot satisfy either form of bound.

end MixedBound -- The comparison does not change equality or membership operators.
