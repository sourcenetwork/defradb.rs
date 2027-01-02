-- A root grouped count must see the same keys as an explicit ID projection.
-- Compare both spellings for any list of books, filter and visibility policy.
-- Rust: crates/engine/query/src/runner/query/select.rs execute_select_attempt
-- Rust: crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate_with_planner, distinct_group_count
namespace RootGroupedCount -- Keep the model independent of other query proofs.

inductive Key where -- Choose the group field supplied by the user.
  | author -- The secondary relation itself.
  | authorID -- Its explicit ID field.
  | published -- A link stored on the primary side.

structure Row where -- Model the data available to a grouped count.
  stored : Option Nat -- The ID found on the row itself.
  reverse : Option Nat -- The ID found by searching the opposite collection.

-- An explicit reverse projection returns no ID for an invisible author.
def project (visible : Nat → Bool) (row : Row) : Option Nat := -- Look up the author before checking permission.
  row.reverse.bind (fun id => if visible id then some id else none) -- No link and no access have the same result.

-- Only secondary keys need the join.
def joinNeeded : Key → Bool -- Pick a route for each spelling.
  | .author | .authorID => true -- Both names require the computed ID.
  | .published => false -- Stored links come directly from the row.

-- Count distinct values after applying the filter, keeping null as a value.
def count (key : Key) (visible : Nat → Bool) (rows : List Row) (keep : Row → Bool) : Nat := -- Take a request and its input.
  let read := if joinNeeded key then project visible else Row.stored -- The route decides how to read every key.
  ((rows.filter keep).map read).eraseDups.length -- Equal keys count only once.

-- Neither secondary spelling can change the number of visible projected IDs.
theorem projected (key : Key) (h : key ≠ .published) (v : Nat → Bool) (rs : List Row) (p : Row → Bool) : -- Exclude the stored side.
    count key v rs p = ((rs.filter p).map (project v)).eraseDups.length := by -- Compare against explicit selection.
  cases key <;> simp [count, joinNeeded] at * -- Both reverse routes agree; the stored case contradicts the premise.

-- The primary count needs no lookup, even if all reverse rows are hidden.
theorem primary (v : Nat → Bool) (rs : List Row) (p : Row → Bool) : -- Allow any policy and filter.
    count .published v rs p = ((rs.filter p).map Row.stored).eraseDups.length := by -- Read only stored IDs.
  rfl -- The primary route chooses the stored field directly.

-- A hidden author cannot be distinguished from a missing link by its key.
theorem hidden (v : Nat → Bool) (id : Nat) (h : v id = false) (s : Option Nat) : -- Choose any denied ID.
    project v ⟨s, some id⟩ = project v ⟨s, none⟩ := by -- Compare with the same row without a link.
  simp [project, h] -- The failed permission check returns no ID.
end RootGroupedCount -- Finish the grouped count laws.
