-- A worker clearing a vector build walks two piles in order: ordinary keys,
-- then pending log rows. Both piles share one page. A sparse page may group
-- adjacent positions, but it cannot spend deletes in the holes between them.
-- This is the selection and run-building arithmetic in KvNodeStore::remove_page
-- (crates/database/db/src/index/vector/store/kv.rs); clear reuses it in each
-- batch. The inputs are already in scan order and after the relevant cursor.
-- We count positions, not encoded bytes, and assume valid position arithmetic.
import Std

namespace VectorDropPending

-- A zero request still budgets one key, as Rust's limit.max(1) does.
def cap (limit : Nat) : Nat := max limit 1

-- Take ordinary keys first; give the log only the leftover page budget.
def page {α β : Type} (epoch : List α) (pending : List β) (limit : Nat) : List α × List β :=
  let first := epoch.take (cap limit)                  -- The ordinary-key scan.
  (first, pending.take (cap limit - first.length))    -- The pending-entry scan.

-- The two scans together take precisely the first page in epoch-then-log order.
theorem page_is_ordered_prefix {α : Type} (epoch pending : List α) (limit : Nat) :
    (page epoch pending limit).1 ++ (page epoch pending limit).2 =
      (epoch ++ pending).take (cap limit) := by
  -- Split the ideal prefix at the boundary between the two piles.
  rw [List.take_append_eq_append_take]
  -- If the ordinary pile is longer than the cap, both formulas leave zero room.
  have room : cap limit - min (cap limit) epoch.length = cap limit - epoch.length := by
    omega
  -- Otherwise both formulas subtract the whole ordinary pile.
  simp only [page, List.length_take, room]

-- The sum of both scans' key counts is no greater than the single cap.
theorem page_within_cap {α β : Type} (epoch : List α) (pending : List β) (limit : Nat) :
    (page epoch pending limit).1.length + (page epoch pending limit).2.length ≤ cap limit := by
  -- Each scan takes at most its own room, and the second gets the first's remainder.
  have first := List.length_take_le (cap limit) epoch
  have second := List.length_take_le (cap limit - (epoch.take (cap limit)).length) pending
  -- With the first count within the cap, subtracting it cannot underflow.
  change (epoch.take (cap limit)).length +
    (pending.take (cap limit - (epoch.take (cap limit)).length)).length ≤ cap limit
  omega

-- Finish forming inclusive runs starting with the open range [first, through].
private def runsFrom (first through : Nat) : List Nat → List (Nat × Nat)
  | [] => [(first, through)]                         -- No more entries: emit the open range.
  | p :: ps =>                                      -- Compare the next scanned position to the open end.
      if through + 1 = p then runsFrom first p ps    -- A neighbor extends the open range.
      else (first, through) :: runsFrom p p ps        -- A gap closes it and starts a new range.

-- An empty scan issues no work; the first row of a nonempty scan starts a run.
def runs : List Nat → List (Nat × Nat)
  | [] => []                                        -- No ranges to send to truncate_log.
  | p :: ps => runsFrom p p ps                        -- The open range initially contains only p.

-- Every position in the inclusive range is charged, even if that row is absent.
private def positions (first through : Nat) : List Nat :=
  List.range' first (through + 1 - first)             -- Start at first, with one slot through the end.

-- List the positions paid for across all the truncate_log calls, in order.
def truncatePositions : List (Nat × Nat) → List Nat
  | [] => []                                        -- No runs means no deletes.
  | (first, through) :: more =>                       -- Pay for all positions in this range before the next.
      positions first through ++ truncatePositions more

-- A run opened for one row costs exactly that one row.
private theorem positions_singleton (p : Nat) : positions p p = [p] := by
  -- Its inclusive length is one.
  have size : p + 1 - p = 1 := by omega
  rw [positions, size]
  rfl

-- Extending an inclusive run by one position adds just that position at the end.
private theorem positions_extend (first through : Nat) (valid : first ≤ through) :
    positions first (through + 1) = positions first through ++ [through + 1] := by
  -- A valid range grows by one slot, at exactly the new endpoint.
  have size : through + 1 + 1 - first = (through + 1 - first) + 1 := by omega
  have last : first + (through + 1 - first) = through + 1 := by omega
  -- Expand the longer range as the old range followed by this endpoint.
  simp only [positions, size, List.range'_1_concat, last]

-- Running the coalescer pays for the open run and precisely the remaining rows.
private theorem runs_from_exact (first through : Nat) (rest : List Nat) (valid : first ≤ through) :
    truncatePositions (runsFrom first through rest) = positions first through ++ rest := by
  -- Follow the remaining input one row at a time, allowing the open endpoints to change.
  induction rest generalizing first through with
  | nil =>
      -- The last run is emitted as it stands.
      simp [runsFrom, truncatePositions]
  | cons p ps ih =>
      by_cases adjacent : through + 1 = p
      · -- A neighbor becomes the new end and contributes one more charged position.
        subst p
        rw [runsFrom, if_pos rfl, ih first (through + 1) (by omega), positions_extend first through valid]
        simp
      · -- A gap emits the open run and starts a fresh singleton, without charging the gap.
        rw [runsFrom, if_neg adjacent, truncatePositions, ih p p (Nat.le_refl p), positions_singleton]
        rfl

-- Coalesced truncations charge precisely the scanned rows in their original order.
theorem runs_delete_only_selected_positions (picked : List Nat) :
    truncatePositions (runs picked) = picked := by
  cases picked with
  | nil => rfl                                      -- No scan result means no work.
  | cons p ps =>                                    -- The first row opens a singleton run.
      simpa [runs, positions_singleton] using runs_from_exact p p ps (Nat.le_refl p)

-- Even with holes in the log, the delete cost of an entire page fits the shared cap.
theorem sparse_page_work_within_cap {α : Type} (epoch : List α) (pending : List Nat) (limit : Nat) :
    (page epoch pending limit).1.length +
      (truncatePositions (runs (page epoch pending limit).2)).length ≤ cap limit := by
  -- Replace truncation costs by exactly the selected rows, then apply the scan bound.
  rw [runs_delete_only_selected_positions]
  exact page_within_cap epoch pending limit

end VectorDropPending
