-- A collection has a list of search indexes. A field may get a new name,
-- but an accepted patch cannot lose an index or quietly retune its scores.
-- Models validate_indexes_not_modified in
-- crates/foundation/schema/src/definition_validation/update_validators.rs.
namespace FulltextPatch -- Keep these names local to this proof.

structure Index where -- Each number stands for one distinct stored value.
  field : Nat -- The name that selects the postings.
  language : Nat -- The analyzer used to split words.
  k1 : Nat -- The term frequency setting.
  b : Nat -- The document length setting.
  deriving DecidableEq -- Equality checks all four values.

def carry (rename : Nat → Nat) (idx : Index) : Index := -- Unchanged names map to themselves.
  { idx with field := rename idx.field } -- Only the field name follows a rename.

def accepts (rename : Nat → Nat) (old proposed : List Index) : Bool := -- Check the whole list.
  decide (old.map (carry rename) = proposed) -- Both membership and order must match.

-- At every position the new list holds exactly the carried entry, or nothing if there was none.
theorem preserved (rename : Nat → Nat) (old proposed : List Index) (i : Nat) -- Pick any position.
    (ok : accepts rename old proposed = true) : -- Suppose validation succeeded.
    proposed[i]? = old[i]?.map (carry rename) := by -- Even a missing entry must stay missing.
  have same : old.map (carry rename) = proposed := of_decide_eq_true ok -- Read the decision.
  rw [← same, List.getElem?_map] -- Looking up a carried list carries exactly the old lookup.

-- Renaming fields without changing anything else never trips the index check.
theorem carry_allowed (rename : Nat → Nat) (old : List Index) : -- Take any old version.
    accepts rename old (old.map (carry rename)) = true := by -- Propose only the carried names.
  simp [accepts] -- The two lists are identical.

end FulltextPatch -- End the search index rules.
