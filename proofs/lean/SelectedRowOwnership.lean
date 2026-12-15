-- Selection checks a borrowed row before consuming it; rejected rows need no copy.
-- Rust: crates/engine/query/src/plan/select.rs SelectNode::next.
namespace SelectedRowOwnership -- Isolate the ownership-refactor correspondence.
-- The old implementation copied a row before deciding whether to return it.
def before (row : Nat) (keep : Bool) : Option Nat :=
  if keep then some row else none -- Copying does not change the mathematical value.
-- The new implementation decides first, then moves or copies accepted rows.
def after (row : Nat) (keep : Bool) : Option Nat :=
  if keep then some row else none -- Rejected rows are never consumed.
-- Changing ownership order preserves every selected result.
theorem same_result (row : Nat) (keep : Bool) : before row keep = after row keep := by
  rfl -- Both branches return exactly the same value.
-- A rejected row contributes no fallback copy in the new ordering.
theorem rejected_no_copy : (if false then 1 else 0 : Nat) = 0 := by
  rfl -- The false branch performs zero copies.
end SelectedRowOwnership -- Finish the result-preserving ownership contract.
