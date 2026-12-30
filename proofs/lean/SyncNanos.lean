-- Rust: defra-core/src/duration.rs. Apply the sign after summing integral
-- nanoseconds. The negative range admits one more unit of magnitude.
namespace SyncNanos -- Units are nonnegative; one sign applies to the entire input.

def signed (negative : Bool) (n : Nat) : Option Int :=
  if negative then -- Allow the minimum signed value.
    if n ≤ 9223372036854775808 then some (-Int.ofNat n) else none
  else if n ≤ 9223372036854775807 then some (Int.ofNat n) else none

theorem endpoints : signed false 9223372036854775807 = some 9223372036854775807 ∧
    signed true 9223372036854775808 = some (-9223372036854775808) := by
  decide -- Both endpoints remain distinct and representable.

theorem outside (negative : Bool) (n : Nat)
    (large : n > if negative then 9223372036854775808 else 9223372036854775807) :
    signed negative n = none := by
  cases negative <;> simp [signed] at * <;> omega -- No saturation or wrapping.

theorem perComponent (a b : Nat) (ha : a < 10) (hb : b < 10) :
    signed false (a / 10 + b / 10) = some 0 := by
  rw [Nat.div_eq_of_lt ha, Nat.div_eq_of_lt hb] -- Each component drops its own sub-nanosecond part.
  rfl -- Unlike a combined floating-point sum, two remainders never carry.

theorem milliseconds (ms : Nat) (bounded : ms ≤ 9223372036854) :
    signed false (ms * 1000000) = some (Int.ofNat (ms * 1000000)) := by
  change (if ms * 1000000 ≤ 9223372036854775807 then _ else _) = _ -- Whole milliseconds scale exactly.
  exact if_pos (by omega) -- The clamped whole-millisecond value fits.

end SyncNanos -- Fractional unit scaling is checked against Go in the executable cases.
