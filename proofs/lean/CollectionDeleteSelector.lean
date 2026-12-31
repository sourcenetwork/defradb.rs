/-!
A client can repeat `name` or `active-only` in a collection delete request.
The HTTP handler looks up each key separately before splitting names or checking
the boolean. A later value must never change the target or scope, even by
replacing an empty or invalid first value with a valid one.

Rust: crates/surfaces/http/src/handlers/collections.rs
`delete_collections_by_names`
-/
namespace CollectionDeleteSelector -- Keep these lookup rules together.

-- Scan the decoded pairs in wire order, without replacing an earlier value.
def first (key : String) : List (String × String) → Option String -- Look for one key among the decoded query pairs.
  | [] => none -- No match means the key was absent.
  | (k, v) :: rest => if k = key then some v else first key rest -- Stop at a match, otherwise keep looking.

-- An arbitrary suffix cannot replace the selected value, even an empty one.
theorem found (key value : String) (rest : List (String × String)) : -- Allow any first value and any later pairs.
    first key ((key, value) :: rest) = some value := by simp [first] -- The first key matches, so lookup returns its value immediately.

-- The other selector and unknown keys do not participate in this decision.
theorem unrelated (key other value : String) (rest : List (String × String)) -- Put another pair before the remaining query.
    (h : other ≠ key) : first key ((other, value) :: rest) = first key rest := by -- A different key must leave the answer unchanged.
  simp [first, h] -- The keys differ, so lookup skips that pair.

-- Once a prefix supplies a value, appending more pairs cannot change it.
theorem stable (key value : String) (seen more : List (String × String)) -- Split the query into pairs already seen and later pairs.
    (h : first key seen = some value) : first key (seen ++ more) = some value := by -- Show that the value already found still wins.
  induction seen with -- Consider the earlier pairs one at a time.
  | nil => simp [first] at h -- An empty list could not have supplied a value.
  | cons pair rest ih => -- For a nonempty list we can use the same promise for its shorter tail.
    obtain ⟨k, v⟩ := pair -- Read the leading key and value.
    by_cases e : k = key -- Does this pair supply the answer?
    · simp [first, e] at h ⊢; exact h -- Both lookups stop here and return the same value.
    · simp [first, e] at h ⊢; exact ih h -- Both skip this pair, so the promise for the tail settles the result.

end CollectionDeleteSelector -- End the rules for first-value lookup.
