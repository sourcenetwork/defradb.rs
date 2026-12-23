-- Story: a select node reads one row at a time from its source and runs a
-- filter on it. A kept row is handed to the response, either moved (when the
-- source can give it up) or copied (when it cannot). A rejected row is skipped.
-- What must never happen: a rejected row gets copied, or a kept row is copied
-- when the source could have moved it. The values returned never change.
/- Rust: `crates/engine/query/src/plan/select.rs` implements `SelectNode::next`. -/
namespace SelectedRowOwnership -- Keep these names out of other proofs.

-- One step's outcome: the row handed on (if any) and how many copies it cost.
structure Step where
  out : Option Nat -- The row the node returns, or none when it is filtered out.
  copies : Nat -- Whole-row copies made while handling this row.
deriving DecidableEq

-- How the row reaches the node: moved costs nothing, a fallback copy costs one.
def acquire (canMove : Bool) : Nat :=
  if canMove then 0 else 1 -- `take_value` moves the row or defaults to `deep_clone`.

-- The shipped order: check the filter on the borrowed row, then take or copy it.
def next (row : Nat) (keep canMove : Bool) : Step :=
  if keep then -- The filter accepted the borrowed row.
    { out := some row, copies := acquire canMove } -- Take it now, copying only as a fallback.
  else
    { out := none, copies := 0 } -- Rejected before any take: nothing copied.

-- The order this change replaced: take or copy first, then run the filter.
def takeFirst (row : Nat) (keep canMove : Bool) : Step :=
  { out := if keep then some row else none, copies := acquire canMove } -- The copy happens either way.

-- Promise: both orders return exactly the same rows.
theorem same_result (row : Nat) (keep canMove : Bool) :
    (next row keep canMove).out = (takeFirst row keep canMove).out := by
  cases keep <;> rfl -- Check the kept and rejected cases one by one.

-- Promise: a rejected row costs no copy, whatever the source can do.
theorem rejected_no_copy (row : Nat) (canMove : Bool) :
    (next row false canMove).copies = 0 := by
  rfl -- The rejected branch never reaches `acquire`.

-- Promise: a kept row from a source that can move it costs no copy.
theorem moved_no_copy (row : Nat) : (next row true true).copies = 0 := by
  rfl -- The move branch of `acquire` is zero.

-- Promise: the shipped order never copies more than the old one did.
theorem never_more_copies (row : Nat) (keep canMove : Bool) :
    (next row keep canMove).copies ≤ (takeFirst row keep canMove).copies := by
  cases keep <;> simp [next, takeFirst] -- Rejected: 0 ≤ anything; kept: equal.

-- Promise: the old order did copy a rejected row from a source that cannot move,
-- so moving the take back above the filter breaks `rejected_no_copy`.
theorem take_first_copies_rejected (row : Nat) :
    (takeFirst row false false).copies = 1 := by
  rfl -- The fallback copy runs before the filter rejects the row.

end SelectedRowOwnership -- Finish the selected-row ownership contract.
