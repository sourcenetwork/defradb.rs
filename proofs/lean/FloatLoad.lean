/-!
A document gets a Float32 field as wide numbers, possibly separated by nulls.
If rounding even one finite number would make it infinite, a setter or CBOR
decoder refuses the field. A loader cannot report an error. It must keep the
whole original field, never a converted prefix. We take each cast's outcome
as given and check how the document combines those outcomes for any list.

Rust: crates/building-blocks/document/src/encoding.rs
`try_retype_float32`, `try_retype_stored_value`
Rust: crates/building-blocks/document/src/document.rs
`set_from`, `stored_field`, `load`, `from_cbor`
-/

namespace FloatLoad -- Keep the field checks together.

inductive Item where -- Abstract the cast, not decimal magnitude comparisons.
  | fits -- Both decimal endpoints round back to finite Float32 values.
  | overflow -- A finite operand rounded to infinity.
  | missing -- A null element does not mask a later number.
  deriving DecidableEq -- We can tell the three cases apart.

-- A caller may replace the field only if every number passes its cast check.
def narrow : List Item → Bool
  | [] => true -- No failing element.
  | .overflow :: _ => false -- Never commit an infinite replacement.
  | _ :: rest => narrow rest -- Keep checking after a number or a null.

-- The check accepts exactly the lists with no overflowing element.
theorem allFit (xs : List Item) : narrow xs = true ↔ Item.overflow ∉ xs := by
  induction xs with -- A failure anywhere invalidates the whole conversion.
  | nil => simp [narrow] -- The empty input cannot overflow.
  | cons x xs ih => cases x <;> simp [narrow, ih] -- Null and fitting heads recurse.

-- The loader chooses between two whole fields, whatever their representation.
def load {α : Type} (xs : List Item) (original converted : α) : α :=
  if narrow xs then converted else original -- The infallible loader keeps the wide value.

-- If any element overflows, loading keeps the entire original field.
theorem preserved {α : Type} (xs : List Item) (bad : Item.overflow ∈ xs) (wide small : α) :
    load xs wide small = wide := by -- The result must be the original, not the candidate.
  exact if_neg (fun h => (allFit xs).mp h bad) -- No partially converted prefix escapes.

-- A leading null cannot hide a later overflow or invalidate a good list.
theorem afterNull (xs : List Item) : narrow (.missing :: xs) = narrow xs := by
  rfl -- Leading null does not hide an overflow.

end FloatLoad -- End of the whole-field checks.
