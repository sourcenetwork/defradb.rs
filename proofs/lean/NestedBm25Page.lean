-- A child can come second in every field and still win after we add the scores.
-- The runner chooses the search bound and adds the hits from each field in turn.
-- Rust: crates/engine/query/src/runner/query/nested_fulltext.rs apply_scoped_relation_fulltext_top_k, compute_scoped_fulltext_scores.
-- We use natural numbers for points: the choice depends on the number of
-- fields, not the score formula or rounding. Each list is in search order.
namespace NestedBm25Page -- Keep these names local to this proof.

abbrev Hits := List (Nat × Nat) -- Each hit names a child and its points.

-- A one-field search needs only the rows through the end of the page.
def fieldLimit (fields : List Hits) (keep : Nat) : Option Nat := -- Decide once for all searches.
  if fields.length = 1 then some keep else none -- Never cut a partial score.

-- The search returns its first hits, or all hits if there is no bound.
def search (limit : Option Nat) (hits : Hits) : Hits := -- Model one ranked result list.
  match limit with -- Interpret the optional count as the search engine does.
  | some k => hits.take k -- Keep only this field's leading children.
  | none => hits -- No points are lost.

-- Count only hits belonging to the child we are scoring, starting at zero.
def points (child : Nat) (hits : Hits) : Nat := -- Read this child's contribution.
  (hits.map fun h => if h.1 = child then h.2 else 0).sum -- Other children add nothing.

-- Add this child's returned points across the requested fields.
def score (child : Nat) (limit : Option Nat) (fields : List Hits) : Nat := -- Score one child.
  (fields.map fun hits => points child (search limit hits)).sum -- Each search uses the same bound.

-- With two or more fields, every child gets its entire unbounded sum, for any page.
theorem combinedScore (fields : List Hits) (child keep : Nat) (many : 2 ≤ fields.length) : -- Any two or more fields.
    score child (fieldLimit fields keep) fields = (fields.map (points child)).sum := by -- Compare against all points.
  have notOne : fields.length ≠ 1 := by omega -- The one-field shortcut cannot apply.
  simp [fieldLimit, notOne, score, search] -- Every search returns all its hits.

-- With just one field the search still stops at the end of the page.
theorem singleSearch (hits : Hits) (keep : Nat) : -- Any one ranked list.
    search (fieldLimit [hits] keep) hits = hits.take keep := by -- Keep its requested prefix.
  rfl -- The one-field case takes exactly that prefix.

-- Child 3 is second on both lists; children 1 and 2 each lead on one.
def exampleFields : List Hits := [[(1, 5), (3, 3)], [(2, 4), (3, 3)]] -- The two searches from the model.

-- The full sum beats both leaders, but cutting each list to one reverses the result.
theorem lostWinner : -- Compare the two policies on the very same data.
    let full := fieldLimit exampleFields 1 -- Ask for the first child by total points.
    score 3 full exampleFields > max (score 1 full exampleFields) (score 2 full exampleFields) ∧ -- Child 3 wins.
    score 3 (some 1) exampleFields < score 1 (some 1) exampleFields := by -- Cutting every field loses it.
  decide -- Six beats five and four; after an early cut zero loses to five.

end NestedBm25Page -- End of the page-bound proof.
