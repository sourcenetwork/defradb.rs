/-!
A reader asks for the passages of books with a particular title. An index can
skip every other book. Keep the usual checks after the scan and keep chunk
storage order, so even tied scores pick the same rows for a limited page.

Models TypeJoinOne.scope_chunk_scan (plan/type_join/type_join_one.rs) and
open_chunk_scope (plan/scan/chunk_scope.rs) in crates/engine/query/src.
-/

namespace ChunkSourceScope

-- The index supplies a stable subsequence of the original chunks, selected by book.
-- Checking those chunks gives the same ordered rows as checking the original list.
theorem same_ordered_candidates {Chunk : Type} (storageOrder : List Chunk)
    (sourceMatches readable : Chunk → Bool) :
    -- The usual checks still include both source and readability.
    (storageOrder.filter sourceMatches).filter (fun c => sourceMatches c && readable c) =
      storageOrder.filter (fun c => sourceMatches c && readable c) := by
  -- Look at one chunk at a time, preserving the order of the list.
  induction storageOrder with
  -- Both paths return nothing for an empty list.
  | nil => rfl
  -- If the source matches, both paths keep the chunk exactly when it is readable.
  -- Otherwise both paths skip it. The remaining chunks agree by induction.
  | cons chunk rest ih =>
    cases h : sourceMatches chunk <;> simp [List.filter_cons, h, ih]

end ChunkSourceScope
