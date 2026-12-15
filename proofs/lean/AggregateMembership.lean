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
end AggregateMembership
