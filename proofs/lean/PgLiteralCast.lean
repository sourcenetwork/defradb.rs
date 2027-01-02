-- Rust: crates/database/pg-compat/src/bridge/expr.rs preserves_literal, typed_literal
-- A client sends a literal with a type, such as (-32768)::int2. The bridge
-- may pass the number through unchanged or refuse the request. It must
-- never erase a cast that would change the answer or the stored value.
namespace PgLiteralCast

-- max is the largest positive integer. The parser supplies the magnitude
-- and the positions of the signs, or no magnitude if conversion is needed.
def bind (max : Nat) (negative outerMinus : Bool) (digits : Option Nat) : Option Nat :=
  digits.bind fun n =>  -- Without digits there is nothing safe to pass through.
    if n ≤ max + (if negative && !outerMinus then 1 else 0) then some n else none  -- Only a negative operand gets the extra unit.

-- No conversion, even when the destination accepts fractional numbers.
theorem refuses_conversion (max : Nat) (negative outerMinus : Bool) :
    bind max negative outerMinus none = none := by rfl  -- No magnitude in, no magnitude out.

-- The extra magnitude is available only to a negative cast operand, never
-- to an outer negation that would run after checking the target width.
theorem admits_exactly (max n : Nat) (negative outerMinus : Bool) :
    bind max negative outerMinus (some n) = some n ↔  -- Acceptance works both ways.
      n ≤ max ∨ (n = max + 1 ∧ negative = true ∧ outerMinus = false) := by  -- Ordinary range or the one extra magnitude.
  cases negative <;> cases outerMinus <;> simp [bind] <;> omega  -- Check all four sign combinations with integer arithmetic.

-- Every successful binding returns exactly the input magnitude.
theorem never_rewrites (max n result : Nat) (negative outerMinus : Bool)
    (h : bind max negative outerMinus (some n) = some result) : result = n := by  -- Assume success.
  simp only [bind, Option.bind] at h  -- Open the check to expose the two possible outcomes.
  split at h <;> simp_all  -- Refusal contradicts success; the other branch returns n itself.

-- A width is measured in significant bits for an integer bound as a double
-- and Unicode characters for VARCHAR. Neither branch shortens the input.
def within {α : Type} (width : α → Nat) (bound : Nat) (x : α) : Option α :=
  if width x ≤ bound then some x else none  -- A value too wide would need rounding or truncation.

-- The width check keeps exactly those values that fit unchanged.
theorem width_preserves {α : Type} (width : α → Nat) (bound : Nat) (x : α) :
    within width bound x = some x ↔ width x ≤ bound := by  -- Show acceptance and fit imply each other.
  unfold within  -- Read the decision directly.
  split <;> simp_all  -- Check both the fitting and overflowing cases.

-- These two characters fit a width of two, not one, regardless of their byte count.
theorem unicode_fits :
    within String.length 2 "é水" = some "é水" ∧ within String.length 1 "é水" = none := by decide

end PgLiteralCast
