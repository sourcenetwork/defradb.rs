-- A reader asks for posts whose author wrote a post titled x. If the author
-- wrote x and y, both posts must match, even when the reader wants only IDs
-- in the inner list. The database must use the title, then hide it unless
-- the reader asked to see it. IDs distinguish posts even with equal titles.
-- Rust: crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs
-- Rust: crates/engine/query/src/mapper/filter/eval_relation.rs eval_relation_conditions_at_depth
-- Rust: crates/engine/query/src/runner/query/nested.rs collect, project
namespace RootFilterProjection -- Compare the joined plan with a direct read of the stored values.

inductive Shape where -- The caller may ask for different keys at the second hop.
  | ids -- The caller only wants the witness IDs.
  | wide -- The caller also asks for the scalar by its schema name.
  | renamed -- The caller asks for the scalar under a different key.
  | shadow -- The caller asks for the ID under the scalar's name.
  deriving DecidableEq -- Compare shapes when deciding which keys to keep.

structure Child where -- An input document before joining.
  id : Nat -- Identity must survive even when this sibling does not match.
  leaf : Nat -- Represent the scalar used by the predicate.

structure Keys where -- An object inside the join or the response.
  id : Nat -- The document selected by the join.
  raw : Option Nat -- The evaluator looks here, not at the alias.
  alias : Option Nat -- The public alias, when requested.

def render (shape : Shape) (needed : Bool) (c : Child) : Keys := -- Render a scan slot under the keys its readers need.
  ⟨c.id, if needed || decide (shape = .wide) then some c.leaf else none, -- Root filtering requires the raw key.
   if shape = .renamed then some c.leaf -- A renamed leaf keeps its original value.
   else if shape = .shadow then some c.id else none⟩ -- An ID named title still stores the ID separately.

def project (shape : Shape) (k : Keys) : Keys := -- Strip only keys, never list elements.
  ⟨k.id, if shape = .wide then k.raw else none, -- Discard a temporary schema key.
   if shape = .renamed ∨ shape = .shadow then k.alias else none⟩ -- Restore the requested alias after filtering.

def passes (test : Nat → Bool) (keys : List Keys) : Bool := -- A missing value cannot witness the predicate.
  keys.any (fun k => k.raw.any test) -- Any matching sibling is enough.

-- Filtering the rendered list gives the same answer as reading the stored values.
theorem membership (shape : Shape) (test : Nat → Bool) (cs : List Child) : -- No restriction on the number or order of witnesses.
    passes test (cs.map (render shape true)) = cs.any (fun c => test c.leaf) := by -- Match exactly the direct comparison.
  simp [passes, List.any_map, Function.comp_def, render, Option.any] -- Every staged object has its schema key.

-- The reader gets exactly the requested fields on every child.
theorem public_keys (shape : Shape) (cs : List Child) : -- Compare the entire list, including duplicates and nonmatches.
    (cs.map (render shape true)).map (project shape) = cs.map (render shape false) := by -- The public result needs no helper.
  cases shape <;> simp [List.map_map, Function.comp_def, render, project] -- Check IDs alone, direct keys, and aliases.

def roots (shape : Shape) (test : Nat → Bool) (rows : List (Nat × List Child)) := -- Each root has its own witness list.
  (rows.filter (fun row => passes test (row.2.map (render shape true)))).map Prod.fst -- Keep the original root, not its witness.

-- Changing what is shown cannot change which root IDs are returned.
theorem change_projection (before after : Shape) (test : Nat → Bool) (rows : List (Nat × List Child)) : -- Either direction is allowed.
    roots before test rows = roots after test rows := by -- Compare root identities with multiplicity.
  simp [roots, membership] -- Both evaluations use the same stored values.

-- Dropping the scalar before the test loses even a child's own exact match.
theorem missing_key_loses_match (c : Child) : -- Exhibit the old narrow projection failure on one witness.
    passes (· == c.leaf) [render .ids false c] = false ∧ -- Rendering only an ID loses the comparison.
    passes (· == c.leaf) [render .ids true c] = true := by -- Retaining the input restores it.
  simp [passes, render, Option.any] -- The same comparison receives none and then the exact value.
end RootFilterProjection -- End the projection laws.
