-- A page of three commits has link counts 0, 0 and 2. Asking for
-- only those counts must still return three rows, not the total 2.
-- An explicit group or a history summary follows its own rules.
-- Rust: crates/engine/query/src/runner/commits/aggregate.rs is_history_summary, count_commit_aggregate_values
-- Rust: crates/engine/query/src/runner/commits.rs execute_commits_query
namespace CommitArrayCounts

inductive Field where -- Classify requested fields before deciding the result shape.
  | scalar | links | heads | reduction -- Only the last case reduces a whole page.

def reduces : Field → Bool -- Is this a history aggregate?
  | .reduction => true -- A bare count or scalar reduction summarizes the page.
  | _ => false -- Links and heads belong to one commit each.

def summary (fields : List Field) : Bool := !fields.isEmpty && fields.all reduces -- Only a nonempty list of reductions may collapse.

theorem array_blocks_summary (fields : List Field) -- Consider any projection containing a per-commit count.
    (h : Field.links ∈ fields ∨ Field.heads ∈ fields) : summary fields = false := by -- Either array prevents a history summary.
  cases yes : fields.all reduces with -- Inspect the test for a pure reduction projection.
  | false => simp [summary, yes] -- One non-reduction is enough.
  | true => -- Otherwise derive a contradiction.
    have all := List.all_eq_true.mp yes -- Every selected field would have to reduce.
    cases h with -- Inspect the witness in the projection.
    | inl member => cases (show false = true from all .links member) -- A links count does not reduce.
    | inr member => cases (show false = true from all .heads member) -- A heads count does not reduce.

abbrev Row := Nat × Nat -- The links and heads counts of one commit.

def render (fields : List Field) (page : List Row) : List Row := -- Render the already selected page.
  if summary fields then [(page.map Prod.fst |>.sum, page.map Prod.snd |>.sum)] else page -- Only a summary combines rows; preserve the rest in order.

theorem no_sibling (page : List Row) : -- Adding a scalar must not affect the counts.
    render [.links, .heads] page = render [.scalar, .links, .heads] page := by -- Compare the same page with and without a sibling.
  rfl -- Neither selection reduces.

theorem count_rows (page : List Row) (fields : List Field) -- Take any page, including an empty page.
    (h : Field.links ∈ fields ∨ Field.heads ∈ fields) : -- At least one count is local to its commit.
    (render fields page).length = page.length := by -- Each selected commit contributes one output row.
  simp [render, array_blocks_summary fields h] -- Use the classification to eliminate the collapse branch.

end CommitArrayCounts
