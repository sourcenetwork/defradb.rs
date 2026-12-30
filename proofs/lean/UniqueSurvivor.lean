/-!
Replicas merge documents that claim the same unique value. A lookup shows the first live public ID.
Removing a holder must never erase another one, let a local duplicate through, or choose by local arrival order.
Upgrade and replay must never lose a surviving claim, skip an older repair or rebuild unaffected indexes.

Rust: crates/database/db/src/index/manager/unique.rs
`save_resolving_unique_conflict`, `save_healing_stale_unique`
Rust: crates/engine/storage/src/index/unique.rs
`save_holders`, `delete`
Rust: crates/database/db/src/definition/migration/format.rs
`rebuild_indexes_owed`
-/
namespace UniqueSurvivor -- Model preserving unique claims across merges and deletions.

-- Use the rank of each public ID as its name. A slot is kept in public
-- order, so its first remaining name answers an equality or range lookup.
def leave (d : Nat) (slot : List Nat) := slot.filter (· != d) -- Remove this ID only.

-- A removal cannot erase any different holder or leave a retry behind.
theorem survives (d x : Nat) (slot : List Nat) : -- No bound on the number of holders.
    x ∈ leave d slot ↔ x ∈ slot ∧ x ≠ d := by -- Exactly the surviving names.
  simp [leave] -- Membership through the filter.

-- When the winner leaves, the next public name is promoted.
theorem promote (a b : Nat) (xs : List Nat) (h : a < b) : -- First two distinct ranks.
    (leave a (a :: b :: xs)).head? = some b := by -- No reconsideration by local ID.
  simp [leave, Nat.ne_of_gt h] -- Skip a and keep b.

-- Deleting a different holder cannot disturb the winner.
theorem retain (a b : Nat) (xs : List Nat) (h : a ≠ b) : -- The head is not leaving.
    (leave b (a :: xs)).head? = some a := by -- Preserve the winner regardless of the tail.
  simp [leave, h] -- The first element passes the filter.

-- Local uniqueness is released precisely when no other holder remains.
theorem released (d : Nat) (xs : List Nat) : -- All sizes, including the empty slot.
    leave d xs = [] ↔ ∀ x ∈ xs, x = d := by -- Every member would have to leave.
  simp [leave, List.filter_eq_nil_iff] -- Characterize an empty filter result.

end UniqueSurvivor -- Finish the model of preserving unique claims across merges and deletions.
