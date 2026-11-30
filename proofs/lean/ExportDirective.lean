-- A response path gives a list of occurrences. The request binds the value
-- only when that list has one entry, even if that entry is itself a list.
-- Rust: query_parse/export.rs capture and occurrences.

namespace ExportDirective

-- Turn one occurrence into a binding and leave every other count unbound.
def capture {Value : Type} (values : List Value) : Option Value :=
  match values with
  | [value] => some value -- Keep the selected value whole.
  | _ => none -- No value or an ambiguous choice gives no binding.

-- A binding succeeds exactly when its input is the singleton of that value.
theorem capture_iff {Value : Type} (values : List Value) (value : Value) :
    capture values = some value ↔ values = [value] := by
  cases values with -- Split off the empty case.
  | nil => simp [capture] -- An empty list cannot give a binding.
  | cons first rest =>
    cases rest with -- Ask if there is a second occurrence.
    | nil => simp [capture] -- The only occurrence is preserved.
    | cons second rest => simp [capture] -- Two or more cannot give a binding.

end ExportDirective
