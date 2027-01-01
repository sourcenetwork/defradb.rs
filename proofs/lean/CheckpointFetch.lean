-- In block/compaction/snapshot.rs recover_staged_lww, a fetched head belongs to the restore
-- transaction. A refusal or rollback cannot publish it or remove an old head.
namespace CheckpointFetch
-- block/compaction/snapshot.rs staged_lww_restore_heads requires registration and read permission.
def fetch (live readable : Bool) : Bool := live && readable
-- A missing registration or denied read prevents a head request.
theorem fetchAccess (live readable : Bool) : fetch live readable = true ↔ live = true ∧ readable = true := by
  simp [fetch] -- Both checks must pass.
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
-- block/compaction/snapshot.rs install journals only a committed advance of a live document.
def update (advance deleted committed : Bool) : Bool := advance && !deleted && committed
-- Creates and replays do not report an update.
theorem noAdvance (deleted committed : Bool) : update false deleted committed = false := by
  simp [update] -- No advance means no update.
-- A deleted document never creates an update row.
theorem tombstone (advance committed : Bool) : update advance true committed = false := by
  simp [update] -- A deletion is not a live update.
-- A live advance has exactly the outcome of its transaction.
theorem liveAdvance (committed : Bool) : update true false committed = committed := by
  simp [update] -- The commit decides publication.
end CheckpointFetch
