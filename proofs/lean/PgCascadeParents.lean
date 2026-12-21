-- Each matched parent can supply a number, text or no key. Follow every
-- real key without turning a number into text, even past a null first row.
-- Rust: crates/database/pg-compat/src/handler/cascade.rs follow_rows and
-- crates/database/pg-compat/src/bridge/mod.rs DeleteSelector::variables,
-- crates/database/pg-compat/src/bridge/ddl.rs cascade_action.
namespace PgCascadeParents

-- Values carry their kind through the walk, rather than a rendered spelling.
inductive Key where
  | number (value : Int) -- A numeric reference.
  | text (value : String) -- The original string, including any quotes.
  | flag (value : Bool) -- A boolean reference.

-- Read the same column from each matched row, skipping missing values.
def keys (rows : List (Option Key)) := rows.filterMap id

-- A key is followed exactly when a matching row supplied it.
theorem exactly_removed (rows : List (Option Key)) (key : Key) :
    key ∈ keys rows ↔ some key ∈ rows := by
  simp [keys, List.mem_filterMap] -- Only present values survive the projection.

-- A key beyond the first row is not lost.
theorem later_parent (prefixRows suffixRows : List (Option Key)) (key : Key) :
    key ∈ keys (prefixRows ++ some key :: suffixRows) := by
  rw [exactly_removed] -- Look for the original value in the input.
  simp -- The row right after the prefix supplies that key.

-- A number never supplies a text reference, even with the same spelling.
theorem numeric_is_not_text (n : Int) (s : String) :
    Key.text s ∉ keys [none, some (.number n)] := by
  simp [keys] -- The two constructors remain distinct and the null is skipped.

-- A single stored pair cannot represent multiple columns on either side.
def singlePair (source target : Nat) : Prop :=
  source = 1 ∧ target ≤ 1 -- An omitted target uses the default column.

-- A composite reference cannot be mistaken for its first pair.
theorem no_partial_reference (source target : Nat) (h : 1 < source ∨ 1 < target) :
    ¬ singlePair source target := by
  unfold singlePair -- Both sides must fit a single pair.
  omega -- At least one side has more than one column.

end PgCascadeParents
