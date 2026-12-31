-- Authors arrive in name order, but a book count can reject some or put others first.
-- The planner must leave that page open until the runner knows the final list.
-- The predicate and final order are inputs, not proved here.
-- Rust: crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner, apply_parent_page
-- Rust: crates/engine/query/src/runner/query/relation_aggregate.rs aggregate_alias_filter, compute_relation_aggregates
import Std -- Use the list laws and natural-number arithmetic.

namespace AggregateParentPage -- Keep the page definitions together.

-- Take the useful prefix before draining the skipped rows, moving only surviving rows.
def trim (rows : List Nat) (skip cap : Nat) : List Nat := -- Zero represents no cap.
  let start := min skip rows.length -- A short list cannot lose more rows than it has.
  let kept := if cap = 0 then rows else rows.take (start + cap) -- Drop a surplus suffix.
  kept.drop start -- Discard the requested prefix of the matches.

-- The user counts from the first row that survives the offset.
def requested (rows : List Nat) (skip cap : Nat) : List Nat := -- Start with the final order.
  if cap = 0 then rows.drop skip else (rows.drop skip).take cap -- No cap keeps the whole tail.

-- Truncating before draining gives the exact requested page, even beyond the last row.
theorem trim_exact (rows : List Nat) (skip cap : Nat) : -- Allow every length and page size.
    trim rows skip cap = requested rows skip cap := by -- Compare the two orders of operations.
  by_cases fits : skip ≤ rows.length -- Can the entire offset be consumed?
  · by_cases unlimited : cap = 0 <;> -- Separate an unlimited suffix from a bounded one.
      simp [trim, requested, unlimited, Nat.min_eq_left fits, List.drop_take, -- Remove the shared prefix.
        show skip + cap - skip = cap by omega] -- Exactly the requested cap is left.
  · have short : rows.length ≤ skip := by omega -- The whole list must be skipped.
    simp [trim, requested, Nat.min_eq_right short, List.drop_of_length_le short, -- Drop the entire input.
      List.take_of_length_le (Nat.le_add_right rows.length cap)] -- No suffix needs trimming.

-- Only a non-grouped, non-cursor query with a deferred aggregate predicate moves its page.
def run (rows : List Nat) (matchesRow : Nat → Bool) (finalOrder : List Nat → List Nat) -- Ordered input and deferred work.
    (deferred grouped cursor : Bool) (skip cap : Nat) : List Nat := -- The other paths own their pages.
  if deferred && !grouped && !cursor then -- No earlier page may hide eligible rows.
    trim (finalOrder (rows.filter matchesRow)) skip cap -- Finish the aggregate work first.
  else requested rows skip cap -- Here the planner already has the final input.

-- The deferred case returns a slice of the unpaged result, whatever the predicate and sort do.
theorem filtered_page (rows : List Nat) (p : Nat → Bool) (sort : List Nat → List Nat) -- Keep both decisions abstract.
    (skip cap : Nat) : run rows p sort true false false skip cap = -- Run the ordinary parent query.
      requested (sort (rows.filter p)) skip cap := by -- Slice the unpaged answer instead.
  exact trim_exact _ _ _ -- The trim law works on any ordered set of matches.

-- A page that has another owner is never skipped or taken again by the runner.
theorem planner_page (rows : List Nat) (p : Nat → Bool) (sort : List Nat → List Nat) -- Supply arbitrary unused post-processing.
    (d g c : Bool) (skip cap : Nat) (owner : d = false ∨ g = true ∨ c = true) : -- Any reason not to defer suffices.
    run rows p sort d g c skip cap = requested rows skip cap := by -- The planner's slice stands.
  rcases owner with h | h | h <;> simp [run, h] -- Each reason disables the late page.

-- One, two and three books give B then C, and reversing the order puts C first.
example : run [1, 2, 3] (· > 1) List.reverse true false false 0 1 = [3] := by decide -- A later match can win.
-- The first page taken too early contains only the rejected author, so B disappears.
example : ((requested [1, 2] 0 1).filter (· > 1)) ≠ -- Page first, then reject A.
    run [1, 2] (· > 1) id true false false 0 1 := by decide -- Reject A first and B fills the page.

end AggregateParentPage -- End of the page contract.
