-- Rust: crates/database/pg-compat/src/bridge/expr.rs preserves_literal, typed_literal
-- The parser has already classified the token and located the minus signs.
-- A missing magnitude represents a literal that would need conversion.
namespace PgLiteralCast

def bind (max : Nat) (negative outerMinus : Bool) (digits : Option Nat) : Option Nat :=
  digits.bind fun n =>
    if n ≤ max + (if negative && !outerMinus then 1 else 0) then some n else none

-- No conversion, even when the destination accepts fractional numbers.
theorem refuses_conversion (max : Nat) (negative outerMinus : Bool) :
    bind max negative outerMinus none = none := by rfl

-- The extra magnitude is available only to a negative cast operand, never
-- to an outer negation that would run after checking the target width.
theorem admits_exactly (max n : Nat) (negative outerMinus : Bool) :
    bind max negative outerMinus (some n) = some n ↔
      n ≤ max ∨ (n = max + 1 ∧ negative = true ∧ outerMinus = false) := by
  cases negative <;> cases outerMinus <;> simp [bind] <;> omega

theorem never_rewrites (max n result : Nat) (negative outerMinus : Bool)
    (h : bind max negative outerMinus (some n) = some result) : result = n := by
  simp only [bind, Option.bind] at h
  split at h <;> simp_all

end PgLiteralCast
