/-!
A reader sorts publishers by author name without necessarily displaying it.
At each join the planner adds only the missing fields and passes on the
remaining path, not a request to sort child rows. Hiding the sort key must
neither change the page nor add a field to the result.

Rust: crates/engine/query/src/planner/joins/selection.rs
`order_paths`, `collect_synthetic_order_selects`
Rust: crates/engine/query/src/planner/joins/child_mapping.rs
`enrich_child_scan_mapping_from_order_by`
Rust: crates/engine/query/src/planner/joins/sub_joins.rs
`apply_relation_sub_joins`
Rust: crates/engine/query/src/planner/joins/join_one.rs
`assemble_type_join_one`
Rust: crates/engine/query/src/plan/orderby.rs
`get_field_value_static`, `traverse_nested_value`
Rust: crates/engine/query/src/planner/builder/ordering_only.rs
`ordering_only_fields`
Rust: crates/engine/query/src/runner/query/nested.rs
`execute_nested_select_with_planner`
Rust: crates/engine/query/src/plan/limit.rs
`next`
-/
namespace OrderChain -- Keep the statements about this planner together.

abbrev Path := List String -- Field names in traversal order.

-- Keep only paths that still need a relation after crossing this field.
def descend (field : String) : Path → List Path -- An unrelated path contributes nothing.
  | head :: next :: last :: rest => if head = field then [next :: last :: rest] else [] -- Strip one matching edge.
  | _ => [] -- Scalars and one-hop keys are handled by this scan mapping.

-- Every required suffix, even a tie-breaker, reaches exactly its own child.
theorem forwarded (orders : List Path) (field next last : String) (rest : Path) : -- Choose any nontrivial suffix.
    next :: last :: rest ∈ orders.flatMap (descend field) ↔ -- A child receives this suffix precisely when
      field :: next :: last :: rest ∈ orders := by -- the parent ordered through that field.
  rw [List.mem_flatMap] -- Consider the parent path that produced the suffix.
  constructor -- Prove necessity as well as sufficiency.
  · rintro ⟨path, member, suffix⟩ -- Recover the original path.
    match path with -- Only a matching long path could have contributed.
    | [] | [_] | [_, _] => simp [descend] at suffix -- Short orders cannot create deeper joins.
    | head :: a :: b :: tail => -- The path crossed at least two relations.
      by_cases h : head = field -- Did it cross this relation?
      · simp [descend, h] at suffix -- A successful descent fixes the tail.
        obtain ⟨rfl, rfl, rfl⟩ := suffix -- Identify the remaining fields.
        exact h ▸ member -- Restore the field removed at the hop.
      · simp [descend, h] at suffix -- A sibling cannot supply this suffix.
  · intro member -- The exact parent path was requested.
    exact ⟨_, member, by simp [descend]⟩ -- It contributes its tail directly.

inductive View where -- Describe the caller's selected prefix.
  | publisher -- Neither relation is displayed.
  | book -- Only a book field is displayed.
  | authorId -- The author is displayed but not the name.
  | authorName -- The entire ordering path is displayed.

structure Fields where -- Distinguish the two joins from the scalar used for comparison.
  book : Bool -- Read the publisher's book.
  author : Bool -- Read that book's author.
  name : Bool -- Include the author's name in the scan mapping.

def selected : View → Fields -- Record only what the caller asked to see.
  | .publisher => ⟨false, false, false⟩ -- Both joins are hidden.
  | .book => ⟨true, false, false⟩ -- The first join already exists.
  | .authorId => ⟨true, true, false⟩ -- The second join exists but lacks the sort key.
  | .authorName => ⟨true, true, true⟩ -- The entire chain is visible.

def helpers (v : View) : Fields := -- Add only dependencies absent from this selection.
  let shown := selected v -- A selected join must be reused rather than synthesized again.
  let order := ["printed", "author", "name"] -- The publisher's comparison path.
  let child := descend "printed" order -- Forward the suffix even when the book was selected.
  { book := !shown.book && order.head? == some "printed" -- Create the first join only if hidden.
    author := !shown.author && child.any (fun p => p.head? == some "author") -- Create a missing author join.
    name := !shown.name && child.contains ["author", "name"] } -- Add the missing leaf to the scan mapping.

-- Each view needs exactly the suffix not already present in its selection.
theorem private_fields (v : View) : helpers v = -- Check what the planner adds, not just the final rank.
    (match v with -- The expected additions follow the caller's stopping point.
     | .publisher => ⟨true, true, true⟩ -- Build both joins and fetch the leaf.
     | .book => ⟨false, true, true⟩ -- Reuse the selected book.
     | .authorId => ⟨false, false, true⟩ -- Only the name is missing.
     | .authorName => ⟨false, false, false⟩) := by -- No helper is needed for a displayed name.
  cases v <;> rfl -- Compute the additions independently for each projection.

def joined (v : View) (rank : Nat) : Option Nat := -- Neither a missing join nor a missing leaf can supply a rank.
  let shown := selected v -- Start with the selected prefix.
  let added := helpers v -- The planner supplies the remaining suffix.
  let book := shown.book || added.book -- A hidden book requires the first synthetic join.
  let author := book && (shown.author || added.author) -- The second join needs the book.
  if author && (shown.name || added.name) then some rank else none -- Only a complete chain reaches the comparator.

-- A projected key is always as complete as a displayed key.
theorem materialized (v : View) (rank : Nat) : joined v rank = some rank := by -- No names turn into missing keys.
  cases v <;> rfl -- Check each stopping point in the selected path.

-- A two-row comparator preserves scan order on ties and then skips zero or one row.
def page (asc skip : Bool) (a b : Option Nat) : Bool := -- True means return the first input row.
  let first := match a, b with -- Compare available ranks in the requested direction.
    | some x, some y => if asc then decide (x ≤ y) else decide (y ≤ x) -- Reverse only the comparison.
    | _, _ => true -- Two lost keys would tie in input order.
  if skip then !first else first -- Offset one chooses the other publisher.

-- Both pages agree with a fully displayed chain, for either direction and input order.
theorem same_page (v : View) (asc skip : Bool) (a b : Nat) : -- The ranks need not be distinct.
    page asc skip (joined v a) (joined v b) = -- The planner can use private keys
    page asc skip (some a) (some b) := by -- just like the fully selected names.
  rw [materialized, materialized] -- Each side of the comparison receives its real key.

-- Represent each displayed edge by a name, pruning at the first absent selection.
def strip : Path → Path → Path -- Selected path, then the internally rendered path.
  | visible :: vs, key :: ks => if key = visible then key :: strip vs ks else [] -- Keep a requested edge and descend.
  | _, _ => [] -- Stop before leaking a helper or inventing a field.

-- Pruning a path containing added sort dependencies returns exactly the requested prefix.
theorem projected (shown hidden : Path) : strip shown (shown ++ hidden) = shown := by -- Include empty and full projections.
  induction shown with -- Inspect one displayed level at a time.
  | nil => rfl -- No book was requested.
  | cons field tail ih => simp [strip, ih] -- Keep the selected field and drop helpers below it.

#print axioms forwarded -- Dependencies of suffix forwarding.
#print axioms private_fields -- Dependencies of the exact per-view additions.
#print axioms materialized -- Dependencies of the complete rank.
#print axioms same_page -- Dependencies of page equivalence.
#print axioms projected -- Dependencies of projection cleanup.

end OrderChain -- End of the projection and ordering laws.
