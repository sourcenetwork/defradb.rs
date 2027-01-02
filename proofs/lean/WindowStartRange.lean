import Std -- Compare signed clock readings with exact integer arithmetic.

/-!
A sample can fit on a clock even though the beginning of its second falls off
its left edge. A writer and a backfill must both refuse that window rather
than move a pre-epoch sample into the future.

Rust: crates/database/db/src/downsample/parse.rs
`bucket_start_nanos`
Rust: crates/database/db/src/downsample/validate.rs
`validate_downsample_write`
Rust: crates/database/db/src/downsample/aggregate.rs
`aggregate_samples_into_windows`
-/
namespace WindowStartRange -- Check signed nanosecond boundaries for both callers.

abbrev Fits (x : Int) : Prop := -9223372036854775808 ≤ x ∧ x ≤ 9223372036854775807 -- Both endpoints of the signed nanosecond clock can be represented.

def start (t width : Int) : Option Int := -- Rust divides toward the lower boundary, then checks the product before returning it.
  let s := t / width * width -- This product is mathematical: failure to fit is checked, not wrapped.
  if Fits s then some s else none -- No caller may use a boundary outside the clock.

-- Every returned interval starts at a legal boundary and contains its sample.
theorem contains (t w s : Int) (positive : 0 < w) (ok : start t w = some s) : -- A returned boundary is aligned, representable, and contains the sample in its half-open interval.
    Fits s ∧ s = t / w * w ∧ s ≤ t ∧ t < s + w := by -- The returned start must fit and bracket the supplied sample.
  have low := Int.emod_nonneg t (Int.ne_of_gt positive) -- Euclidean division leaves the offset between zero and the width, even before 1970.
  have high := Int.emod_lt_of_pos t positive -- The leftover fraction is strictly shorter than the interval.
  have splitTime := Int.emod_add_ediv' t w -- Adding this offset to the exact boundary recovers the original timestamp.
  simp only [start, Fits] at ok -- Only the successful range check can have produced a boundary.
  unfold Fits -- Expose the same pair of bounds in the promised result.
  split at ok -- Separate a representable product from a refusal.
  · -- The returned value is exactly the product, so the offset bounds apply.
    injection ok with eq -- Identify the returned timestamp with the exact product.
    omega -- The remainder bounds put the sample in this interval.
  · -- A refusal has no timestamp in it.
    contradiction -- An absent result cannot be the returned timestamp.

-- A valid timestamp is refused exactly when its containing interval starts too early.
theorem refuses (t w : Int) (valid : Fits t) (positive : 0 < w) : -- For a valid input and a positive width, only the lower clock edge can be crossed.
    start t w = none ↔ t / w * w < -9223372036854775808 := by -- Refusal means the start is earlier than the clock can represent.
  have earlier := Int.ediv_mul_le t (Int.ne_of_gt positive) -- Rounding down cannot carry a valid timestamp past the upper edge.
  simp only [start, Fits, ite_eq_right_iff, reduceCtorEq, imp_false] -- Compare the checked product to the lower edge, including equality as success.
  omega -- The upper bound follows from the input, leaving just the lower bound.

end WindowStartRange -- The caller never receives a wrapped start.
