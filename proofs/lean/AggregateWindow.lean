-- A reader asks for a single number, possibly from a page of books.
-- The runner can read all matches directly or ask the planner for a page.
-- Neither route may give the reducer a book outside the requested page.
-- Rust: crates/engine/query/src/runner/query/select.rs QueryRunner::execute_select_attempt
-- Rust: crates/engine/query/src/runner/query/aggregate.rs QueryRunner::execute_top_level_aggregate_with_planner
-- Rust: crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info
-- Rust: crates/engine/query/src/planner/joins/mod.rs Planner::apply_joins
-- Rust: crates/engine/query/src/planner/joins/filter_only.rs Planner::apply_filter_only_joins
-- Rust: crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins
-- Rust: crates/engine/query/src/planner/builder/groupby.rs Planner::apply_groupby_ordering_limit
-- The input is the readable matches; ordering itself is the collection planner's job.
namespace AggregateWindow

-- A missing page means neither offset nor limit was requested.
structure Page where
  -- How many matching rows to skip.
  offset : Nat
  -- An omitted cap and a zero cap both mean keep the whole tail.
  limit : Option Nat

-- The ordinary select applies offset before the cap, even with no cap.
def window (page : Option Page) (rows : List α) : List α :=
  -- Only a requested page changes the input.
  match page with
  | none => rows -- No pagination.
  | some p => -- Skip first, then keep at most a positive limit.
    let tail := rows.drop p.offset -- An offset past the end gives no rows.
    match p.limit with
    | none | some 0 => tail -- No bound on this tail.
    | some (n + 1) => tail.take (n + 1) -- Keep the requested prefix.

-- A relation filter or index may already require planning, even without a page.
def inputs (planned : Bool) (order : Option (List α → List α))
    (page : Option Page) (rows : List α) : List α := -- The page belongs to these matches only.
  -- A page or an order also requires the ordinary select, not a full scan reduction.
  if planned || order.isSome || page.isSome then
    window page ((order.getD id) rows) -- Only the target's order and page are used.
  else rows -- The direct reducer sees all matches in scan order.

-- For either route, every reducer sees precisely its own ordered window.
theorem route_exact (planned : Bool) (order : Option (List α → List α))
    (page : Option Page) (rows : List α) (reduce : List α → β) : -- Any result type is allowed.
    reduce (inputs planned order page rows) = reduce (window page ((order.getD id) rows)) := by -- No order means keep scan order.
  -- Split on whether a sort or a page was requested, including neither.
  cases order <;> cases page <;> cases planned <;> rfl

-- The number of inputs is capped only after subtracting the offset, never below zero.
theorem input_count (planned : Bool) (rows : List α) (skip : Nat) (cap : Option Nat) :
    (inputs planned none (some ⟨skip, cap⟩) rows).length = -- COUNT counts these selected rows.
      -- The smaller of the remaining count and a positive cap wins.
      if cap.getD 0 = 0 then rows.length - skip else min (cap.getD 0) (rows.length - skip) := by
  -- For an omitted cap use the length of the tail; otherwise distinguish zero from positive.
  cases cap with
  | none => simp [inputs, window] -- Drop alone.
  | some n => cases n <;> simp [inputs, window] -- Drop alone or drop then take.

-- Ordering before a one-book page changes the sum, including on the formerly direct path.
theorem page_not_full : (inputs false (some List.reverse) (some ⟨0, some 1⟩) [2, 5, 9]).sum = 9 ∧
    [2, 5, 9].sum ≠ 9 := by -- Dropping the window must be observable.
  -- The most expensive book costs nine; all three together cost sixteen.
  decide

-- A joined page can give a different answer from both taking first and counting all matches.
theorem skip_before_cap : inputs true none (some ⟨1, some 1⟩) [2, 5, 9] = [5] ∧
    ([2, 5, 9].take 1).drop 1 ≠ [5] := by -- Swap the two operations to test the wrong rule.
  -- Capping before skipping leaves nothing instead of the second book.
  decide

-- A join carries the current stream's ordering, not a history of indexes.
def afterJoin (ordered : Bool) (newDriver : Option Bool) : Bool :=
  -- No change of driver preserves order; otherwise only the new driver's order counts.
  newDriver.getD ordered

-- An inverted filter lookup drives books by author, not price, so it must restore price order.
theorem filter_inversion (ordered : Bool) (sort : List α → List α) (books : List α) :
    -- Only a stream known to be ordered may bypass the sort.
    (if afterJoin ordered (some false) then books else sort books) = sort books := by
  -- Even a fully ordered book index is no longer the source.
  rfl

-- Trusting the displaced price index gives the wrong book on the first page.
theorem stale_order : ([2, 5, 9].take 1).sum ≠ ([9, 5, 2].take 1).sum := by
  -- Author order starts at two while descending price starts at nine.
  decide

end AggregateWindow -- The reducer's arithmetic is independent of the input selection.
