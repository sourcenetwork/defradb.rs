/-!
A datastore writer replaces a chunked value. It writes indices below the new
count and removes the remaining old tail. Cleanup must never narrow the count
256 to byte zero or delete an index just written. Larger counts must be refused.

Rust: crates/engine/storage/src/stores/datastore.rs extra_chunks, DatastoreTxn::put_chunked
-/
namespace ChunkTail -- A count can be one more than the largest byte index.

def stale (count index : Nat) : Prop := count ≤ index ∧ index < 256 -- Cleanup uses a half-open range.

-- Cleanup never includes any index written by this put.
theorem disjoint (count index : Nat) (written : index < count) : ¬stale count index := by -- A written index precedes the tail.
  intro h -- Assume that index was selected for cleanup.
  exact Nat.not_le.mpr written h.1 -- The lower bound contradicts the write.

-- A full value leaves no cleanup work, including at byte zero.
theorem full (index : Nat) : ¬stale 256 index := by -- The count remains a natural number.
  intro h -- A stale index would have to be on both sides of 256.
  exact Nat.not_le.mpr h.2 h.1 -- The half-open tail is empty.

-- A 255-chunk replacement removes exactly the last index.
theorem last (index : Nat) : stale 255 index ↔ index = 255 := by -- No earlier chunk is stale.
  unfold stale -- Expose both range bounds.
  omega -- One natural lies in this range.

end ChunkTail -- Only individual indices may be converted to bytes.
