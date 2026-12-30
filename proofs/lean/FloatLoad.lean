/-!
A document receives a scalar (one item) or a list. Float64, mixed lists
and lists with a forbidden null pass through unchanged. Only a compatible
Float32 input can be refused for finite overflow. A loader cannot report
that error, so it must keep the whole original field, never a converted
prefix. We take each cast's outcome as given and check lists of any length.

Rust: crates/building-blocks/document/src/encoding.rs
`try_retype_float32`, `try_retype_stored_value`
Rust: crates/building-blocks/document/src/document.rs
`set_from`, `stored_field`, `load`, `from_cbor`
-/

namespace FloatLoad -- Keep the field checks together.

inductive Item where -- Abstract the cast, not decimal magnitude comparisons.
  | fits -- Both decimal endpoints round back to finite Float32 values.
  | overflow -- A finite operand rounded to infinity.
  | missing -- Null needs a nullable element type.
  | other -- A nonnumeric element prevents conversion of the whole list.
  | nonfinite -- An input already infinite or NaN did not overflow on this cast.
  deriving DecidableEq -- Each item has a distinct outcome.

-- A mixed list or a null at a required position rules out conversion.
def compatible (nullable : Bool) : List Item → Bool
  | [] => true -- Empty lists match both element types.
  | .other :: _ => false -- The field is not a numeric list.
  | .missing :: rest => nullable && compatible nullable rest -- Check the remaining elements too.
  | _ :: rest => compatible nullable rest -- Magnitude does not determine shape.

-- Even a mismatch after an overflowing number disqualifies the entire input.
theorem shape (nullable : Bool) (xs : List Item) :
    compatible nullable xs = true ↔
      Item.other ∉ xs ∧ (nullable = true ∨ Item.missing ∉ xs) := by
  induction xs with -- Inspect every possible position of the mismatch.
  | nil => simp [compatible] -- No mismatched position.
  | cons x xs ih => cases x <;> cases nullable <;> simp_all [compatible] -- Only nullability affects nulls.

-- Only finite numbers cast to infinity count as overflows.
def narrow : List Item → Bool
  | [] => true -- No failing element.
  | .overflow :: _ => false -- Never commit an infinite replacement.
  | _ :: rest => narrow rest -- Keep checking after a number or a null.

-- The check accepts exactly the lists with no overflowing element.
theorem allFit (xs : List Item) : narrow xs = true ↔ Item.overflow ∉ xs := by
  induction xs with -- A failure anywhere invalidates the whole conversion.
  | nil => simp [narrow] -- The empty input cannot overflow.
  | cons x xs ih => cases x <;> simp [narrow, ih] -- Check every remaining number.

inductive Action where -- A passed-through field is not a rejected write.
  | keep -- Preserve the source without reporting an error.
  | reject -- Refuse a compatible Float32 input with a finite overflow.
  | convert -- Publish the whole converted field.

-- Decide whether to convert before interpreting any failed cast.
def classify (float32 nullable : Bool) (xs : List Item) : Action :=
  if float32 && compatible nullable xs then
    if narrow xs then .convert else .reject -- The entire list is eligible.
  else .keep -- Wider fields and incompatible lists need no cast.

-- Any mismatched item takes precedence over overflow, in either order.
theorem passThrough (float32 nullable : Bool) (xs : List Item)
    (skip : float32 = false ∨ Item.other ∈ xs ∨ (nullable = false ∧ Item.missing ∈ xs)) :
    classify float32 nullable xs = .keep := by
  apply if_neg -- No eligible Float32 list can satisfy the pass-through condition.
  simp only [Bool.and_eq_true, shape] -- Translate the scan into membership conditions.
  intro h -- A conversion would require every position to match.
  rcases skip with wide | mixed | ⟨required, missing⟩
  · simp [wide] at h -- Float64 is never narrowed.
  · exact h.2.1 mixed -- A nonnumber is incompatible.
  · simp [required, missing] at h -- A required element cannot be null.

-- A compatible Float32 write is refused exactly when a finite number overflows.
theorem refused (nullable : Bool) (xs : List Item) (ok : compatible nullable xs = true) :
    classify true nullable xs = .reject ↔ Item.overflow ∈ xs := by
  simp [classify, ok, allFit] -- Every eligible cast either fits or overflows.

-- Keep the source on both pass-through and refusal; load has no error channel.
def load {α : Type} (float32 nullable : Bool) (xs : List Item) (original converted : α) : α :=
  match classify float32 nullable xs with
  | .convert => converted -- Commit only the whole candidate.
  | _ => original -- No converted prefix escapes.

-- If any element overflows, loading keeps the entire original field.
theorem preserved {α : Type} (float32 nullable : Bool) (xs : List Item)
    (bad : Item.overflow ∈ xs) (wide small : α) :
    load float32 nullable xs wide small = wide := by
  have fails : narrow xs ≠ true := fun h => (allFit xs).mp h bad -- No successful cast.
  unfold load classify -- Both possible non-converting paths preserve the source.
  by_cases eligible : (float32 && compatible nullable xs) = true
  · rw [if_pos eligible, if_neg fails] -- The loader catches refusal without a partial conversion.
  · rw [if_neg eligible] -- A mismatched value passes through as a whole.

-- Only a permitted null leaves the rest of the decision unchanged.
theorem afterNull (xs : List Item) : classify true true (.missing :: xs) = classify true true xs := by
  rfl -- A nullable null cannot mask a later overflow.

-- An already nonfinite value cannot create a new overflow or hide a later one.
theorem nonfinite (nullable : Bool) (xs : List Item) :
    classify true nullable (.nonfinite :: xs) = classify true nullable xs := by
  rfl -- This item passes both scans.

end FloatLoad -- End of the whole-field checks.
