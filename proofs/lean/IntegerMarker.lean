-- Rust: crates/engine/storage/src/encoding/varint/decode.rs,
-- decode_varint_ascending, decode_varint_descending and decode_uvarint_ascending.
-- A negative signed prefix is a width, not a value. An unsigned prefix
-- below zero is never a small integer, even with enough following bytes.
namespace IntegerMarker -- The marker for zero is 136; eight bytes fit.

def negativeWidth (marker : Nat) : Option Nat := -- A signed marker below zero.
  if marker < 136 ∧ 136 - marker ≤ 8 then some (136 - marker) else none -- Restrict the payload to eight bytes.

-- Every admitted negative marker consumes one through eight payload bytes.
theorem bounded (m n : Nat) (h : negativeWidth m = some n) : 1 ≤ n ∧ n ≤ 8 := by -- Signed directions share this decoder.
  unfold negativeWidth at h -- Inspect the marker guard.
  split at h -- Separate admission and refusal.
  · have eq := Option.some.inj h -- Recover the exact width.
    omega -- The marker is below zero and at most eight away.
  · contradiction -- Refusal carries no width.

-- The lower signed boundary is exact, including the full-width marker.
theorem lower (m : Nat) (h : m < 136) : negativeWidth m = none ↔ m < 128 := by -- Compare width and marker bounds.
  unfold negativeWidth -- Use the width check.
  split -- A valid width has an explicit payload.
  · simp only [Option.some_ne_none, false_iff] -- A present width is not refusal.
    omega -- Subtracting eight from the zero marker gives 128.
  · simp only [true_iff] -- Refusal means that the width was too large.
    omega -- The marker lies below the signed range.

-- Small unsigned integers are nonnegative before the conversion to an unsigned word.
theorem unsigned (m : Int) (h : 136 ≤ m) : 0 ≤ m - 136 := by -- No wrapping conversion can occur.
  omega -- The lower marker guard supplies the bound.

end IntegerMarker -- Native tests also check the suffix after valid extrema.
