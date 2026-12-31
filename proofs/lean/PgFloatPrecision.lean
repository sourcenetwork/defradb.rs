/-!
A PostgreSQL client declares a floating column and later asks for its stored value.
Single precision must round where double precision does not, with matching wire types.
An out-of-range precision must not create a table.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`, `column_to_sdl_field`, `sql_type_to_defra`
-/
namespace PgFloatPrecision -- Map PostgreSQL declarations to stored fields.

inductive Kind where -- These are the only outcomes of a precision request.
  | single -- Use the single precision field and wire type.
  | double -- Preserve a double precision field and wire type.
  | invalid -- No field or table may be installed.

def field (p : Nat) : Kind := -- Classify the precision in bits, not decimal digits.
  if p = 0 then .invalid else if p ≤ 24 then .single else if p ≤ 53 then .double else .invalid -- The two allowed ranges meet at 24 and 25.

-- All legal narrow declarations agree with REAL.
theorem narrow (p : Nat) (lo : 1 ≤ p) (hi : p ≤ 24) : field p = .single := by -- Check both ends of the lower interval.
  simp [field, hi, show p ≠ 0 by omega] -- The zero case cannot occur.

-- Larger valid declarations agree with unqualified FLOAT.
theorem wide (p : Nat) (lo : 25 ≤ p) (hi : p ≤ 53) : field p = .double := by -- Check both ends of the upper interval.
  simp [field, hi, show p ≠ 0 by omega, show ¬p ≤ 24 by omega] -- No single-precision branch can be selected.

-- Invalid declarations cannot silently default to double precision.
theorem reject (p : Nat) (bad : p = 0 ∨ 53 < p) : field p = .invalid := by -- Refuse at either boundary.
  rcases bad with h | h -- Classify the invalid side.
  · simp [field, h] -- Zero is not an unspecified precision.
  · simp [field, show p ≠ 0 by omega, show ¬p ≤ 24 by omega, show ¬p ≤ 53 by omega] -- There is no wider supported type.

end PgFloatPrecision -- Only supported precisions have a stored representation.
