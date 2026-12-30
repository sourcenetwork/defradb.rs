/-!
A caller requests a JSON number or list at a declared precision.
An overflowing number must reject the whole conversion, not turn into null.
The caller can still choose its own fallback after rejection.

Rust: crates/building-blocks/document/src/encoding.rs
`json_to_normal_value_for_kind`, `json_to_normal_value_for_array_kind`, `json_float32`
-/
namespace TypedJsonFloat -- A caller requests a JSON number or list at a declared precision.

inductive Slot where -- A typed JSON list distinguishes absence from bad data.
  | absent | number (bits : Nat) | overflow -- The number carries its rounded Float32 bits.

def convert : List Slot → Option (List (Option Nat)) -- A scalar is a one-number list here.
  | [] => some [] -- Empty lists are valid.
  | .overflow :: _ => none -- Overflow is not a null element.
  | .absent :: rest => (convert rest).map (none :: ·) -- Keep the missing value in place.
  | .number bits :: rest => (convert rest).map (some bits :: ·) -- Preserve the rounded bits.

-- Conversion fails for the whole field even when an earlier value was representable.
theorem rejectList (before after : List Slot) : -- The invalid entry can be anywhere.
    convert (before ++ (.overflow :: after)) = none := by -- No prefix escapes.
  induction before with -- Peel one entry at a time.
  | nil => rfl -- The first value is out of range.
  | cons x xs ih => cases x <;> simp only [List.cons_append, convert, ih] <;> rfl -- Propagate failure through both kinds of valid slot.

-- A real null next to a representable decimal is not an error.
theorem keepNull (bits : Nat) : -- Include every representable endpoint.
    convert [.absent, .number bits] = some [none, some bits] := by -- Do not compact or reorder.
  rfl -- Conversion keeps both positions.

end TypedJsonFloat -- A failed number rejects the whole field and valid values keep their positions.
