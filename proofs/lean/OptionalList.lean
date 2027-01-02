/-!
A client reads a document with an optional list of floats. The list can be
absent, empty or populated. A present list must render exactly like a required
list. A bad number must fail the read, never turn into a null or a partial list.

Rust: crates/building-blocks/document/src/encoding.rs
`normal_value_to_json`
Rust: crates/building-blocks/document/src/document.rs
`to_map`
-/
namespace OptionalList -- Model a checked scalar renderer by success or failure.

variable {α β : Type} -- Inputs of one float width and their JSON tokens.

def array (render : α → Option β) : List α → Option (List β) -- Render each element in order.
  | [] => some [] -- Empty is a real list.
  | x :: xs => do -- A failure prevents publication of the whole list.
      let token ← render x -- No fallback JSON null on a non-finite number.
      return token :: (← array render xs) -- Preserve order and prior tokens.

def optional (render : α → Option β) : Option (List α) → Option (Option (List β)) -- Keep absence distinct from failure.
  | none => some none -- Only an absent list is null.
  | some xs => (array render xs).map some -- Use the required-list conversion.

-- A present list gives the same result whether or not the field is optional.
theorem present (render : α → Option β) (xs : List α) :
    optional render (some xs) = (array render xs).map some := by
  rfl -- The two present-list forms share every numeric token.

-- A missing list renders as null without failing the read.
theorem missing (render : α → Option β) : optional render none = some none := by
  rfl -- Absence is successful, unlike a failed conversion.

-- One bad number anywhere in a present list rejects the entire list.
theorem reject (render : α → Option β) (pre post : List α) (bad : α) (h : render bad = none) :
    optional render (some (pre ++ bad :: post)) = none := by
  have failure : array render (pre ++ bad :: post) = none := by
    induction pre with -- Check a failing element at any position.
    | nil => simp [array, h] -- The first item fails.
    | cons x xs ih => cases hx : render x <;> simp [array, hx, ih] -- Neither outcome can mask failure.
  rw [present, failure] -- Optionality does not convert errors to nulls.
  rfl -- Propagate the failure.

end OptionalList -- Nullable elements use a separate Rust variant.
