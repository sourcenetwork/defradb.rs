-- A scan or transaction owner handles the head of a line of ready work.
-- A pause lets another task run and leaves the current line untouched.
-- Rust: crates/engine/query/src/plan/scan.rs ScanNode::next,
-- IndexScanNode::next in crates/engine/query/src/plan/index_scan.rs, and
-- crates/database/db/src/txn/owner/actor.rs own; the shared budget crosses
-- crates/engine/query/src/doc_stream.rs DocStream::next_with_budget through
-- LensedAutoCommitDocStream, LensedDocStream and AutoCommitDocStream, and the
-- per-entry collect_all_with_budget path in
-- crates/engine/storage/src/index/iterator.rs.
-- Recursive scans share that budget through get_by_index_scan in
-- crates/database/db/src/read/doc.rs and get_by_index_scan_with_budget in
-- crates/database/db/src/read/doc/index_scan.rs; get_by_index_scan_inner in
-- crates/database/db/src/read/lensed/autocommit/scan.rs and
-- crates/database/db/src/read/lensed/fetcher/scan.rs; and resolve_in_order in
-- crates/database/db/src/read/index_order.rs. Probes, not result counts, cost work.
namespace CooperativeQueryTurns

-- An index branch charges setup, every probe (empty or not), and every resolution.
def branchWork (probes resolved : Nat) : Nat := probes + 1 + resolved

-- Empty branches cannot leave a shared budget unchanged.
theorem branch_work_is_positive (probes resolved : Nat) :
    0 < branchWork probes resolved := by
  -- Setup is positive before any resolution work is added.
  exact Nat.lt_of_lt_of_le (Nat.zero_lt_succ probes) (Nat.le_add_right _ _)

-- A branch returning no rows still charges every probe it performed.
theorem empty_results_charge_every_probe (probes : Nat) :
    branchWork probes 0 = probes + 1 := by
  -- No resolution work removes either the probe costs or the branch setup.
  rfl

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
