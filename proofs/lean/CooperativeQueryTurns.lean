-- A scan or transaction owner handles the head of a line of ready work.
-- A pause lets another task run and leaves the current line untouched.
-- Rust: crates/engine/query/src/plan/scan.rs ScanNode::next,
-- IndexScanNode::next in crates/engine/query/src/plan/index_scan.rs, and
-- crates/database/db/src/txn/owner/actor.rs own; the shared budget crosses
-- crates/engine/query/src/doc_stream.rs DocStream::next_with_budget through
-- LensedAutoCommitDocStream, LensedDocStream and AutoCommitDocStream, and the
-- per-entry collect_all_with_budget path in
-- crates/engine/storage/src/index/iterator.rs.
namespace CooperativeQueryTurns

-- An index branch costs at least one unit, even when no document matches.
def branchWork (fetched matched : Nat) : Nat := max (max fetched matched) 1

-- Empty branches cannot leave a shared budget unchanged.
theorem branch_work_is_positive (fetched matched : Nat) :
    0 < branchWork fetched matched := by
  -- The minimum charge is one regardless of the branch's result count.
  exact Nat.lt_of_lt_of_le Nat.zero_lt_one (Nat.le_max_right _ _)

-- The work already processed and the work still waiting form one line.
def line (done waiting : List α) : List α :=
  done ++ waiting

-- Moving the next item to the processed list preserves every item in order.
theorem step_preserves_line (done waiting : List α) (next : α) :
    line (done ++ [next]) waiting = line done (next :: waiting) := by
  -- Regroup the concatenation around the item that just ran.
  simp [line, List.append_assoc]

-- A pause copies neither the consumed prefix nor the waiting suffix.
theorem slice_preserves_line (work : List α) (slice : Nat) :
    line (work.take slice) (work.drop slice) = work := by
  -- The prefix and suffix join back into the original line.
  exact List.take_append_drop slice work

end CooperativeQueryTurns
