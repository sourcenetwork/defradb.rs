-- Rust: schema/src/field_kind.rs. The alias changes spelling, not list shape,
-- element nullability, or the persisted numeric tag.
namespace FloatAlias -- Use the field-kind wire codes.

def code (list required : Bool) : Nat :=
  if list then (if required then 7 else 20) else (if required then 24 else 6)

def read (name : String) (list required : Bool) : Option Nat :=
  if name = "Float" ∨ name = "Float64" then some (code list required) else none

theorem alias (list required : Bool) :
    read "Float" list required = read "Float64" list required := by
  simp [read] -- Both spellings resolve before falling back to a named kind.

theorem requiredScalar : read "Float" false true = some 24 := by
  decide -- The persisted tag is distinct from the nullable scalar and both arrays.

theorem named (s : String) (h : s ≠ "Float") (k : s ≠ "Float64") (a b : Bool) :
    read s a b = none := by
  simp [read, h, k] -- Exact spelling only; no prefix match.

end FloatAlias -- The parser handles Float32 independently.
