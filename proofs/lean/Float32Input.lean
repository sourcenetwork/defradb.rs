/-!
Every number must still be finite after conversion. A real null in a nullable
list is allowed; it is not how a conversion failure is represented. The proof
takes the conversion result as given and checks the entire list.

Rust: crates/engine/query/src/plan/mutation/create_conversions.rs
`checked_float32`, `json_array_to_normal_value_with_kind`
-/
namespace Float32Input

-- Each item describes the result of a cast, not its machine implementation.
inductive Item where
  | absent -- A real null.
  | finite -- A number that still fits.
  | overflow -- A number that became infinite.

-- Whether this element may be stored in the field.
def valid (nullable : Bool) : Item → Bool
  | .absent => nullable -- Only a nullable list can store this null.
  | .finite => true -- Store the rounded number.
  | .overflow => false -- Never return an infinity as a number or as a null.

-- An overflow anywhere prevents a successful list conversion.
theorem rejects (nullable : Bool) (before after : List Item) :
    -- Split at the bad element, leaving any number of good ones on either side.
    (before ++ Item.overflow :: after).all (valid nullable) = false := by
  -- The middle contribution fails independently of either side.
  simp [List.all_append, valid]

-- In a nullable list the only reason for this check to fail is overflow.
theorem nullable_ok (xs : List Item) : xs.all (valid true) = true ↔ Item.overflow ∉ xs := by
  -- Check one element at a time.
  induction xs with
  | nil => simp -- An empty list passes.
  | cons x more ih => -- Consider the head and the already checked rest.
    cases x <;> simp [valid, ih] -- The two legal heads leave the tail's answer.

-- This completes the conversion rule.
end Float32Input
