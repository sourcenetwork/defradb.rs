-- In snapshot.rs recover_staged_lww, a fetched head belongs to the restore
-- transaction. A refusal or rollback cannot publish it or remove an old head.
namespace CheckpointFetch
-- A block is present if it was there before or the authorized restore committed.
def present (prior allowed committed : Bool) : Bool := prior || (allowed && committed)
-- Refusing a read leaves the blockstore unchanged.
theorem denied (prior committed : Bool) : present prior false committed = prior := by
  simp [present] -- The denied attempt contributes no block.
-- An aborted install leaves the original bytes alone.
theorem aborted (prior allowed : Bool) : present prior allowed false = prior := by
  simp [present] -- No writes from the transaction survive.
-- A successful restore retains the verified head.
theorem installed (prior : Bool) : present prior true true = true := by
  simp [present] -- The committed head is present regardless of its prior state.
end CheckpointFetch
