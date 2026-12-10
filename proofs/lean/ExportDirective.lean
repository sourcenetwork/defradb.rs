-- A response path gives a list of occurrences. The request binds the value
-- only when that list has one entry, even if that entry is itself a list.
-- `found` models the walk that produces the list: rows of a list are all
-- entered with the same path, an object follows the named field, and a
-- scalar met before the path ends reaches nothing.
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

-- The response a path walks: a scalar (any value the walk does not enter,
-- null included), a list of rows, or an object of named fields.
inductive Json where
  -- A value the path ends on or cannot enter.
  | leaf : Nat → Json
  -- A list: the walk enters every row with the same path.
  | arr : List Json → Json
  -- An object: the walk follows the field the path names.
  | obj : List (String × Json) → Json

mutual
-- Every value the path reaches in a response, in document order
-- (Rust: `occurrences`, which counts them and keeps the first).
def found : Json → List String → List Json
  -- An empty path selects the value whole, a list or null included.
  | value, [] => [value]
  -- A list passes the same path to each of its rows.
  | .arr rows, key :: tail => foundRows rows (key :: tail)
  -- An object follows the named field with the rest of the path.
  | .obj fields, key :: tail => foundField key tail fields
  -- A scalar has no field to follow.
  | .leaf _, _ :: _ => []
-- The values reached in each row, concatenated.
def foundRows : List Json → List String → List Json
  -- No rows reach nothing.
  | [], _ => []
  -- The first row's values come before the rest's.
  | row :: rows, path => found row path ++ foundRows rows path
-- The values reached through the field called `key`, if the object has one.
def foundField (key : String) (tail : List String) : List (String × Json) → List Json
  -- An object without the field reaches nothing.
  | [] => []
  -- The first field with the name is followed.
  | (k, v) :: rest => if k = key then found v tail else foundField key tail rest
end

-- Promise: an empty path selects the value itself, whatever its shape.
theorem empty_path_finds_the_value (value : Json) : found value [] = [value] := by
  -- every constructor takes the first equation
  cases value <;> simp [found]

-- Promise: a list's occurrences are its first row's followed by the rest's.
theorem rows_add_up (row : Json) (rows : List Json) (key : String) (tail : List String) :
    found (.arr (row :: rows)) (key :: tail) =
      found row (key :: tail) ++ found (.arr rows) (key :: tail) := by
  -- unfold one step of the list case on both sides
  simp [found, foundRows]

-- Promise: an object without the named field gives no occurrence.
theorem missing_key_finds_nothing (key : String) (tail : List String) :
    found (.obj []) (key :: tail) = [] := by
  -- the field search runs out
  simp [found, foundField]

-- Promise: a scalar met before the path ends gives no occurrence.
theorem leaf_has_no_field (n : Nat) (key : String) (tail : List String) :
    found (.leaf n) (key :: tail) = [] := by
  -- the leaf equation for a non-empty path
  simp [found]

-- Promise: a path binds exactly when the walk reaches exactly one value.
theorem binds_iff_one_occurrence (value : Json) (path : List String) (v : Json) :
    capture (found value path) = some v ↔ found value path = [v] := by
  -- this is `capture_iff` applied to the walk's result
  exact capture_iff (found value path) v

-- Promise: two rows that both hold the field give two values, so no binding.
theorem two_rows_do_not_bind :
    capture (found (.arr [.obj [("t", .leaf 1)], .obj [("t", .leaf 2)]]) ["t"]) = none := by
  -- the walk reaches two leaves
  simp [found, foundRows, foundField, capture]

end ExportDirective
