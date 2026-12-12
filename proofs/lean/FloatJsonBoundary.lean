/-!
A client reads a stored float as JSON. The renderer may use an integer spelling
only when no magnitude or sign would be lost. We model whole finite values by
their exact mathematical integer, and represent negative zero separately.
Rust owner: `crates/building-blocks/document/src/encoding.rs::float64_to_json`.
Fractional and non-finite values and the mechanics of decimal formatting are
outside this integer-conversion proof.
-/

namespace FloatJsonBoundary

-- The first whole value above the signed 64-bit range is exactly representable.
def edge : Int := 2 ^ 63

-- The result records the chosen spelling, and the number attached to it.
inductive Token where
  | signed (value : Int)   -- A decimal signed integer.
  | unsigned (value : Int) -- A decimal unsigned integer.
  | float (value : Int)    -- The input bypassed integer conversion.
  | negativeZero          -- The input keeps its negative sign.
  deriving DecidableEq

-- An integer alone cannot distinguish the two zero signs.
inductive Whole where
  | integer (value : Int) -- Every whole value other than negative zero.
  | negativeZero         -- Its own case, even though its magnitude is zero.

-- The switches can restore either old bug, independently of the other.
def render (exactBoundary keepSign : Bool) : Whole → Token
  -- Sending negative zero through the integer path destroys its sign.
  | .negativeZero => if keepSign then .negativeZero else .signed 0
  | .integer value =>
    -- The old upper comparison admitted this number to a saturating cast.
    if value = edge then
      if exactBoundary then .unsigned value else .signed (edge - 1)
    -- A whole value in the half-open range needs no rounding or saturation.
    else if -edge ≤ value ∧ value < edge then .signed value
    -- Outside the range, keep the float representation.
    else .float value

-- Every whole number in the signed interval is emitted unchanged.
theorem signed_range (n : Int) (lo : -edge ≤ n) (hi : n < edge) :
    render true true (.integer n) = .signed n := by
  -- The strict upper bound excludes the unsigned special case.
  have notEdge : n ≠ edge := by omega
  -- The two bounds select the signed branch, with the original value.
  simp [render, notEdge, lo, hi]

-- The unsigned spelling preserves the exact upper boundary.
theorem exact_boundary : render true true (.integer edge) = .unsigned edge := by
  -- Only the first condition matches.
  simp [render]

-- Negative zero keeps its sign; the integer spelling for positive zero stays.
theorem signed_zero :
    render true true .negativeZero = .negativeZero ∧
    render true true (.integer 0) = .signed 0 := by
  -- Evaluate the two concrete branches independently of any float tolerance.
  decide

-- Neither side of the interval may saturate an out-of-range value.
theorem outside_range (n : Int) (outside : n < -edge ∨ edge < n) :
    render true true (.integer n) = .float n := by
  -- The boundary is positive, so a number below its negative cannot equal it.
  have pos : 0 < edge := by decide
  have lower : -edge < edge := by omega
  -- On each side, one of the signed range comparisons must fail.
  rcases outside with below | above
  -- Being below the signed interval rules out both the special upper case
  -- and signed narrowing before we simplify.
  · have notEdge : n ≠ edge := by omega
    have outsideSigned : ¬ (-edge ≤ n) := by omega
    -- The false lower bound leaves the original Float spelling.
    simp [render, notEdge, outsideSigned]
  -- Being above the interval rules out the upper special case and the signed cast.
  · have notEdge : n ≠ edge := by omega
    have outsideSigned : ¬ (n < edge) := by omega
    -- The false upper bound leaves the Float spelling instead of saturating.
    simp [render, notEdge, outsideSigned]

-- Reinstating the old upper comparison reproduces the incorrect maximum.
theorem saturating_boundary_loses_value :
    render false true (.integer edge) = .signed (edge - 1) := by
  -- The bad branch saturates instead of switching representation.
  simp [render]

-- Reinstating the old integer path for negative zero erases its sign.
theorem casting_zero_loses_sign : render true false .negativeZero = .signed 0 := by
  -- An integer zero has only one spelling.
  rfl

end FloatJsonBoundary
