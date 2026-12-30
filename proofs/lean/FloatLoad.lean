-- Rust: document/src/encoding.rs retype_float32. Model each non-null cast
-- by whether it would replace a finite number with infinity.
namespace FloatLoad -- Failure is atomic over the entire field.

inductive Item where -- Abstract the cast, not decimal magnitude comparisons.
  | fits -- Includes the decimal representation of the finite endpoint.
  | overflow -- A finite operand rounded to infinity.
  | missing -- A null element does not mask a later number.
  deriving DecidableEq

def narrow : List Item → Bool
  | [] => true -- No failing element.
  | .overflow :: _ => false -- Never commit an infinite replacement.
  | _ :: rest => narrow rest -- Keep checking after a number or a null.

theorem allFit (xs : List Item) : narrow xs = true ↔ Item.overflow ∉ xs := by
  induction xs with -- A failure anywhere invalidates the whole conversion.
  | nil => simp [narrow] -- The empty input cannot overflow.
  | cons x xs ih => cases x <;> simp [narrow, ih] -- Null and fitting heads recurse.

def load {α : Type} (xs : List Item) (original converted : α) : α :=
  if narrow xs then converted else original -- The infallible loader keeps the wide value.

theorem preserved {α : Type} (xs : List Item) (bad : Item.overflow ∈ xs) (wide small : α) :
    load xs wide small = wide := by
  exact if_neg (fun h => (allFit xs).mp h bad) -- No partially converted prefix escapes.

theorem afterNull (xs : List Item) : narrow (.missing :: xs) = narrow xs := by
  rfl -- Leading null does not hide an overflow.

end FloatLoad -- Fallible callers report the field rather than retaining it.
