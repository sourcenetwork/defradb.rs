/-!
Replicas merge documents that claim the same unique value. A lookup shows the first live public ID.
Removing a holder must never erase another one, let a local duplicate through, or choose by local arrival order.
Upgrade and replay must never lose a surviving claim, skip an older repair or rebuild unaffected indexes.

Rust: crates/database/db/src/index/manager/unique.rs
`save_resolving_unique_conflict`, `save_healing_stale_unique`
Rust: crates/engine/storage/src/index/unique.rs
`UniqueIndex::save_holders`, `UniqueIndex::delete`, `UniqueIndex::update`, `UniqueIndex::holders`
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

-- A range scan can return the same key as bytes instead of the written text.
inductive Reading where -- Only the representation differs.
  | text (payload : List Nat) -- A string from the document.
  | blob (payload : List Nat) -- The bytes returned by a scan.
  | optional (payload : List Nat) -- The same string in a present optional field.

-- Each of these readings names the same physical slot for the same payload.
def location : Reading → List Nat -- Omit the common index prefix.
  | .text bytes | .blob bytes | .optional bytes => bytes -- Encoding drops the variant.

-- A winner already holds the destination. Remove the old claim only on a real move.
def replay (winner : Nat) (old new : Reading) (slot : List Nat) := -- Inspect the old slot.
  if location old = location new then slot else leave winner slot -- Never delete a shared key.

-- A change of representation cannot lose the winner or any waiting claimant.
theorem sameLocation (winner : Nat) (bytes others : List Nat) : -- Singletons have no others.
    replay winner (.text bytes) (.blob bytes) (winner :: others) = winner :: others ∧ -- Scan spelling.
    replay winner (.text bytes) (.optional bytes) (winner :: others) = winner :: others := by -- Optional spelling.
  simp [replay, location] -- The comparison sees identical encoded keys.

end UniqueSurvivor -- Finish the model of preserving unique claims across merges and deletions.
