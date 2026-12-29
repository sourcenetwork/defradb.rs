-- We want John's score even when the answer does not show anyone's name.
-- Fetch the fields mentioned by the question, including both sides of a
-- choice. A missing field and a field the scan forgot are not interchangeable.
-- Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
-- Rust: crates/engine/query/src/mapper/filter/inspection.rs referenced_fields
namespace GroupFilterInputs -- One member at a time, then the whole group.

abbrev Row := Nat → Option Nat -- Number the columns and values; none is a missing value.
inductive Test where -- A predicate may mention more than one column.
  | equal (field value : Nat) -- A scalar comparison.
  | both (a b : Test) -- Both conditions must hold.
  | either (a b : Test) -- One condition is enough.
  | negate (a : Test) -- Invert the answer, not the fields we must read.

def fields : Test → List Nat -- Walk the predicate before scanning any documents.
  | .equal k _ => [k] -- The value on the right is not a field name.
  | .both a b | .either a b => fields a ++ fields b -- Keep both branches.
  | .negate a => fields a -- Look through a logical wrapper.

def matchesRow (row : Row) : Test → Bool -- Ask the question on the supplied row.
  | .equal k v => row k == some v -- A missing entry does not supply the requested value.
  | .both a b => matchesRow row a && matchesRow row b -- Logical AND.
  | .either a b => matchesRow row a || matchesRow row b -- Logical OR.
  | .negate a => !(matchesRow row a) -- Logical NOT.

def scan (keys : List Nat) (row : Row) : Row := -- Read only the planned fields.
  fun k => if k ∈ keys then row k else none -- Nothing else is available to the matcher.

-- Any scan containing all predicate leaves makes the same decision as a full read.
theorem covered (row : Row) (keys : List Nat) (p : Test) (h : ∀ k ∈ fields p, k ∈ keys) :
    matchesRow (scan keys row) p = matchesRow row p := by -- Induct on the question, not its answer.
  induction p with -- Each child needs only its own fields.
  | equal k v => simp [matchesRow, scan, h k (by simp [fields])] -- The physical slot was read.
  | both a b left right | either a b left right => -- The parent contains both sets of leaves.
    have l := left (fun k hk => h k (by simp [fields, hk])) -- Restrict coverage to the left.
    have r := right (fun k hk => h k (by simp [fields, hk])) -- And to the right.
    simp only [matchesRow, l, r] -- The operation sees the same two answers.
  | negate a inner => simp only [matchesRow, inner h] -- Negating equal results preserves equality.

-- The planner adds the referenced fields to whatever the caller already requested.
theorem predicate_preserved (output : List Nat) (p : Test) (row : Row) :
    matchesRow (scan (output ++ fields p) row) p = matchesRow row p := by
  apply covered -- It suffices to check every referenced key.
  intro k hk -- The render list may be empty.
  simp [hk] -- The appended input list supplies this key independently of output.

-- Keeping the very same sequence of scores preserves count and both inputs to AVG.
theorem reductions (rows : List Row) (output : List Nat) (p : Test) (score : Nat) :
    let read := scan ((score :: output) ++ fields p) -- The operand is needed as well as the predicate.
    (rows.filter (fun r => matchesRow (read r) p)).map (fun r => read r score) =
    (rows.filter (fun r => matchesRow r p)).map (fun r => r score) := by
  simp only [predicate_preserved] -- Every member receives the same verdict as a full read.
  simp [scan] -- The operand is always present in the scan plan.

-- Without the added key the same matching member disappears from the result.
theorem missing_loses_match :
    matchesRow (scan [] (fun _ => some 10)) (.equal 1 10) ≠ matchesRow (fun _ => some 10) (.equal 1 10) := by
  decide -- Read the same physical value with and without the slot.

end GroupFilterInputs -- No law assumes that a predicate was already evaluated.
