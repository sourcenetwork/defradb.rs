/-!
A peer or a local writer supplies a register value.
A finite number may round to a finite endpoint but must never create an infinite vote.
The model isolates the narrowing check from other wire validation.

Rust: crates/building-blocks/crdt/src/field/lww/projection.rs
`project`, `array`
-/
namespace RegisterFloat -- A peer or a local writer supplies a register value.

inductive Sample where -- Classify the wire number after rounding to its declared width.
  | fits | overflow | nonfinite -- Only the middle case creates a new infinity.

def vote : List Sample → Bool -- A scalar is one sample; a list contributes its present entries.
  | [] => true -- Null slots and empty lists need no conversion.
  | .overflow :: _ => false -- Refuse a finite number rounded to infinity.
  | _ :: rest => vote rest -- Other numbers keep the previous projection rules.

-- A bad element at any position prevents a register update.
theorem refuse (before after : List Sample) : -- Both sides may have valid entries.
    vote (before ++ (.overflow :: after)) = false := by -- Do not retain a valid prefix.
  induction before with -- Look for the first bad entry.
  | nil => rfl -- The overflow is first.
  | cons x xs ih => cases x <;> first | rfl | exact ih -- Stop now or check the tail.

-- An already non-finite scalar is not overflow caused by narrowing.
theorem unchanged : vote [.nonfinite] = true ∧ vote [.fits] = true := by -- Keep the old votes.
  exact ⟨rfl, rfl⟩ -- Neither rounds a finite number to infinity.

end RegisterFloat -- Only a finite value that becomes infinite fails the narrowing check.
