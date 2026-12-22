/-!
A relation aggregate has a number or null. Membership searches exact values,
not rounded numbers. Negated membership complements that answer. A malformed
operand returns an error, never a successful nonmatch.
Rust: crates/engine/query/src/runner/query/relation_aggregate.rs,
evaluate_alias_condition and compute_relation_aggregates.
-/
namespace AggregateMembership
-- None represents null; integers stand for exact numeric equivalence classes.
abbrev Value := Option Int
-- An absent array is a malformed operand, not an empty array.
def membership (value : Value) (operand : Option (List Value)) (negated : Bool) :
    Except Unit Bool :=
  -- Only an array can be searched.
  match operand with
  | none => .error () -- Preserve the operand error.
  | some values => .ok (if negated then !(values.contains value) else values.contains value)
-- Every listed exact value matches positive membership.
theorem listed_matches (value : Value) (values : List Value) :
    membership value (some (value :: values)) false = .ok true := by
  -- The first element witnesses membership, including null.
  simp [membership]
-- Negation includes null precisely when the array excludes null.
theorem absent_null_matches_negation (values : List Value)
    (absent : none ∉ values) :
    membership none (some values) true = .ok true := by
  -- Complement the false positive-membership answer.
  simp [membership, absent]
-- A malformed operand cannot be mistaken for a row that does not match.
theorem malformed_is_error (value : Value) (negated : Bool) :
    membership value none negated = .error () := rfl
-- Validate a flat predicate before looking at any parent rows.
def filterRows (rows : List Value) (logical : Bool) (operand : Option (List Value)) :
    Except Unit (List Value) :=
  -- A logical operator cannot compare a scalar aggregate.
  if logical then .error () else
    -- Only an array can be searched, even with no rows.
    match operand with
    | none => .error ()
    | some values => .ok (rows.filter values.contains)
-- Neither malformed shape can disappear when there are no rows.
theorem invalid_before_rows (rows : List Value) (operand : Option (List Value)) :
    filterRows rows true operand = .error () ∧ filterRows rows false none = .error () := by
  -- Both branches reject before the filter runs.
  exact ⟨rfl, rfl⟩
end AggregateMembership
