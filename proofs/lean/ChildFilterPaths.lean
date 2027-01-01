-- A reader asks for posts whose author wrote a post called x. If the author
-- also wrote y, both x and y must appear. Asking to see the author's name
-- must never hide a match or reveal the other fields used to find it.
-- Rust: crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
-- Rust: crates/engine/query/src/planner/joins/selection_join.rs apply_selection_relation_join
-- Rust: crates/engine/query/src/planner/joins/relation_paths.rs relation_filter_paths
namespace ChildFilterPaths -- Model one path and one parent's list at a time.

inductive Segment where -- Schema classification, not the spelling of a key.
  | relation -- Follow another collection.
  | property -- Read a value already present on the document.

def joins : List Segment → Nat -- Count only the leading relation fields.
  | [] => 0 -- No more fields.
  | .property :: _ => 0 -- Even a relation-shaped object is local data.
  | .relation :: tail => joins tail + 1 -- Continue through the target schema.

-- The planner follows every relation and stops at the first JSON property.
theorem stop (n : Nat) (tail : List Segment) : -- Any number of real hops may precede JSON.
    joins (List.replicate n .relation ++ .property :: tail) = n := by -- Ignore every property after the cut.
  induction n with -- Walk the known relation prefix.
  | zero => rfl -- The first field is already local.
  | succ n ih => simp [List.replicate_succ, joins, ih] -- Add precisely one join.

structure Post where -- A child row with its related author.
  title : Nat -- Titles stand for arbitrary equality keys.
  author : Nat -- A projected name represented by its identifier.

def evidence (depth : Nat) (siblings : List Post) : List Nat := -- The private schema slot.
  if depth ≥ 2 then siblings.map Post.title else [] -- One author alone does not supply the inverse list.

def render (shown : Bool) (p : Post) : Nat × Option Nat := -- The public slot has no list field.
  (p.title, if shown then some p.author else none) -- Only include the author on request.

def select (shown : Bool) (wanted : Nat) (siblings : List Post) := -- Plan a two-hop child filter.
  let depth := joins [.relation, .relation, .property] -- Author, posts and title.
  let titles := evidence depth siblings -- Fetch all titles before testing the children.
  (siblings.filter (fun _ => titles.any (· == wanted))).map (render shown) -- Test the witness, render the row.

-- A matching title keeps the entire author's list; otherwise the list is empty.
theorem answer (shown : Bool) (wanted : Nat) (rows : List Post) : -- Both projections use the same predicate.
    select shown wanted rows = -- The whole list survives exactly when some sibling matches.
      if rows.any (fun p => p.title == wanted) then rows.map (render shown) else [] := by -- Compare against an independent test on the posts.
  unfold select -- Reduce the plan to a filter with one answer for this parent.
  simp only [joins, evidence, Nat.reduceAdd, Nat.le_refl, if_true, List.any_map, Function.comp_def] -- Relate the private titles to the rows.
  cases h : rows.any (fun p => p.title == wanted) <;> simp [h] -- Keep all or discard all.
  have all : rows.filter (fun _ => true) = rows := by -- The constant true filter is the identity.
    clear h -- The identity holds for any rows.
    induction rows <;> simp_all -- Keep each head and the entire tail.
  rw [all] -- Map the requested projection over all surviving rows.

-- Showing the name leaves exactly the same sequence of titles.
theorem private_slot (wanted : Nat) (rows : List Post) : -- Hiding the author cannot change membership or order.
    (select true wanted rows).map Prod.fst = (select false wanted rows).map Prod.fst := by -- Compare the title part of both outputs.
  simp [select, List.map_map, Function.comp_def, render] -- Projecting the title forgets only the visible name.

-- Stopping at the author misses even a single post matching its own title.
theorem first_hop_misses (p : Post) : -- A concrete obstruction to a shallow plan.
    (evidence 1 [p]).any (· == p.title) = false ∧ select false p.title [p] = [(p.title, none)] := by -- Contrast missing evidence with a full match.
  simp [evidence, answer, render] -- Even a single matching post distinguishes the plans.
end ChildFilterPaths -- End of the child-list laws.
