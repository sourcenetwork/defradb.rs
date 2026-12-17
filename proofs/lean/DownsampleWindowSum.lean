import Std

/-! A window adds signed 64-bit samples to a wide running total. A prefix can
    be outside the small range, but it is not written: only the completed
    total is passed to the destination. The Float cast itself is a parameter;
    the proof shows that its input is the exact total, not how IEEE rounds it.
    Rust: `WindowSum::{add,to_value}` in `downsample/types.rs`,
    `aggregate_samples_into_windows` in `downsample/aggregate.rs`, and
    `numeric_value_to_normal_value` in `downsample/parse.rs` under
    `crates/database/db/src/`. -/

namespace DownsampleWindowSum

-- These are the actual inclusive bounds of the signed destination integer.
abbrev FitsInt (n : Int) : Prop := -9223372036854775808 ≤ n ∧ n ≤ 9223372036854775807

-- The Rust accumulator can hold any signed 128-bit value.
def FitsWide (n : Int) : Prop :=
  -170141183460469231731687303715884105728 ≤ n ∧ n ≤ 170141183460469231731687303715884105727

-- Adding samples from left to right matches the ordinary sum plus the starting value.
theorem fold_exact (samples : List Int) (total : Int) :
    samples.foldl (· + ·) total = total + samples.sum := by
  -- Peel off the first sample; addition can regroup without changing the result.
  induction samples generalizing total with
  | nil => simp
  | cons x xs ih => simp [ih, Int.add_assoc]

-- Every sum is bounded by the number of samples times the endpoint on each side.
private theorem sum_bounds (samples : List Int) (valid : ∀ x ∈ samples, FitsInt x) :
    -9223372036854775808 * (samples.length : Int) ≤ samples.sum ∧
    samples.sum ≤ 9223372036854775807 * (samples.length : Int) := by
  -- The empty sum is zero; adding one sample adds at most one endpoint in either direction.
  induction samples with
  | nil => simp
  | cons x xs ih =>
    have hx := valid x (by simp)
    have hs := ih (fun y hy => valid y (by simp [hy]))
    simp only [FitsInt] at hx
    simp only [List.length_cons, List.sum_cons]
    omega

-- Every prefix with a u64-bounded count of i64 samples fits the checked wide add.
theorem prefix_fits_wide (samples : List Int) (valid : ∀ x ∈ samples, FitsInt x)
    (count : samples.length ≤ 18446744073709551615) :
    FitsWide (samples.foldl (· + ·) 0) := by
  -- Combine the worst possible samples with the largest possible count.
  have bounds := sum_bounds samples valid
  have countInt : (samples.length : Int) ≤ 18446744073709551615 := by omega
  rw [fold_exact, Int.zero_add]
  unfold FitsWide
  omega

-- Finalization tags an exact total as an Int or as needing the Float conversion.
def finalize (total : Int) : Int ⊕ Int :=
  if FitsInt total then .inl total else .inr total

-- An Int destination only stores an Int-tagged total.
def storeInt : Int ⊕ Int → Option Int
  | .inl n => some n
  | .inr _ => none

-- A Float destination casts the total regardless of its tag.
def storeFloat (cast : Int → α) : Int ⊕ Int → α
  | .inl n | .inr n => cast n

-- A completed integer window is stored exactly when its final sum fits, regardless of prefixes.
theorem int_disposition (samples : List Int) :
    storeInt (finalize (samples.foldl (· + ·) 0)) =
      if FitsInt samples.sum then some samples.sum else none := by
  -- Rewrite to the exact sum, then split the final range check.
  rw [fold_exact, Int.zero_add]
  by_cases h : FitsInt samples.sum
  · simp only [finalize, if_pos h, storeInt]
  · simp only [finalize, if_neg h, storeInt]

-- The Float destination always casts the exact completed total, even when Int refuses it.
theorem float_disposition (cast : Int → α) (samples : List Int) :
    storeFloat cast (finalize (samples.foldl (· + ·) 0)) = cast samples.sum := by
  -- Both tags feed the same total to the cast.
  rw [fold_exact, Int.zero_add]
  by_cases h : FitsInt samples.sum
  · simp only [finalize, if_pos h, storeFloat]
  · simp only [finalize, if_neg h, storeFloat]

end DownsampleWindowSum
