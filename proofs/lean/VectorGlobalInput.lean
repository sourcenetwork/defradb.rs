-- Rust: crates/engine/query/src/planner/builder/mod.rs plan_with_index_info
-- Rust: crates/engine/query/src/planner/builder/groupby.rs is_global_aggregate, apply_groupby_ordering_limit
-- A reader sorts three items by similarity and asks for one answer.
-- The nearest item costs 10. The total of all three is 60. Adding an
-- index must not turn the question about the total into one about an item.
namespace VectorGlobalInput

-- The page can contain a summary of the whole collection or individual rows.
inductive Target where
  | whole | perRow

-- Start with amounts in nearest-first order. k is the requested page size.
def candidates (target : Target) (indexed : Bool) (k : Nat) (ranked : List Nat) : List Nat :=
  match target, indexed with  -- Can the scan stop before reading the other rows?
  | .perRow, true => ranked.take k  -- An indexed page can stop at its last item.
  | _, _ => ranked  -- A summary needs everything, just like the ordinary scan.

-- For any page size, the summary counts and adds every row, with or without an index.
theorem aggregates (indexed : Bool) (k : Nat) (rows : List Nat) :
    let input := candidates .whole indexed k rows  -- Ask the planner for the summary's inputs.
    (input.sum, input.length) = (rows.sum, rows.length) := by  -- Compare with the full list.
  cases indexed <;> rfl  -- Both routes supply exactly that list.

-- For an ordinary page, stopping early gives the same items as paging after a full scan.
theorem nearest (rows : List Nat) (k : Nat) :
    (candidates .perRow true k rows).take k = (candidates .perRow false k rows).take k := by
  simp [candidates, List.take_take]  -- Taking the first k twice changes nothing.

-- The three-item example really does detect accidentally paging before adding.
theorem truncated_total : (candidates .perRow true 1 [10,20,30]).sum ≠ (60 : Nat) := by decide

end VectorGlobalInput
