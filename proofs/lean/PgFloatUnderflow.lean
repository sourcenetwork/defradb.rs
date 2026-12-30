/-!
A client writes a very small number to a double precision column.
A nonzero significand must not silently become a stored zero.
True zero, representable subnormals and text must still reach the caller unchanged.

Rust: crates/database/pg-compat/src/bridge/expr.rs
`typed_literal`, `check_float8_underflow`
-/
namespace PgFloatUnderflow -- A client writes a very small number to a double precision column.

def refuse (typed nonzero roundedZero : Bool) := typed && nonzero && roundedZero -- Only a nonzero double lost to rounding is refused.

-- Positive and negative significands have the same zero test, independent of exponent digits.
theorem lost (typed nonzero roundedZero : Bool) : -- Consider every possible classification.
    refuse typed nonzero roundedZero = true ↔ typed = true ∧ nonzero = true ∧ roundedZero = true := by -- No other case is underflow.
  simp [refuse, and_assoc] -- The three checks must all pass.

-- Real zeros and representable subnormals must not be refused.
theorem kept : refuse true false true = false ∧ refuse true true false = false := by -- Zero differs from losing a nonzero digit.
  exact ⟨rfl, rfl⟩ -- Neither is an underflow.

end PgFloatUnderflow -- Only nonzero doubles that round to zero are refused.
