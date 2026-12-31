/-!
A client uses a padded integer or an unsigned exponent in a SQL predicate.
Rendering that operand must not change digits, sign or the text of a string.
The document parser needs one integer digit before a decimal point and a valid exponent.

Rust: crates/database/pg-compat/src/bridge/expr.rs
`write`, `write_number`
-/
namespace PgNumericSpelling -- A client uses a padded integer or an unsigned exponent in a SQL predicate.

def decimal (digits : List Nat) (acc : Nat) : Nat := -- Read each digit in order, without converting to floating point.
  digits.foldl (fun n digit => n * 10 + digit) acc -- Every existing integer digit contributes exactly once.

-- Removing any number of initial zero digits leaves the exact magnitude, including beyond binary64 precision.
theorem padded (zeros : Nat) (digits : List Nat) : -- Put padding only before the first significant digit.
    decimal (List.replicate zeros 0 ++ digits) 0 = decimal digits 0 := by -- Read the two forms as integers.
  induction zeros with -- Check each possible amount of padding.
  | zero => rfl -- With no padding the lists agree.
  | succ n ih => -- One more leading zero still leaves the accumulator zero.
    simpa [List.replicate_succ, decimal] using ih -- Continue at the previous amount of padding.

def signed (negative : Bool) (digits : List Nat) := -- Carry the SQL sign separately from the magnitude.
  if negative then -(decimal digits 0 : Int) else (decimal digits 0 : Int) -- No binary rounding is needed.

-- Both signs retain the exact same value after removing padding.
theorem preserved (negative : Bool) (n : Nat) (digits : List Nat) : -- Compare the signed values.
    signed negative (List.replicate n 0 ++ digits) = signed negative digits := by -- The sign is unchanged.
  unfold signed -- Compare only the original and normalized magnitudes.
  rw [padded] -- The preceding result justifies replacing one by the other.

end PgNumericSpelling -- Keep the signed value without changing text operands.
