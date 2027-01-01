/-!
# MergedCompositeGeneration

The story: a node merges a document's composite and remembers its CID in an
in-memory cache. That memory describes one generation of durable document
state. Purging or truncating the document advances the generation, then a peer
offers the same unchanged history again and the node considers the cache entry
before merging.

What must never happen: a cache entry recorded at an older generation is
treated as current, so a purged or truncated document is skipped instead of
merged again. Recording a composite at the current generation still counts as
merged, even if an earlier merge finishes recording later. Recording another
composite leaves unrelated entries unchanged.

Rust owners: crates/database/db/src/database/mod.rs
`DB::merged_composite_generation` and
`DB::invalidate_merged_composites_on_commit`;
crates/database/db/src/merge/merge_handler/composite.rs
`DbMergeHandler::has_merged_composite`;
crates/database/db/src/merge/merge_handler/mod.rs
`DbMergeHandler::record_merged_composites`, `record_merged` and `MergedCids`.

The same cache rules hold for the collection blocks of a branchable
collection, whose generation only an unfiltered truncate advances:
`DB::merged_collection_generation`,
`DB::invalidate_merged_collections_on_commit`,
`DbMergeHandler::has_merged_collection` and
`DbMergeHandler::record_merged_collections`.
-/

namespace MergedCompositeGeneration

-- A cache maps each composite CID to the document generation in which that
-- CID was merged, or `none` when it has no entry.
abbrev Cache := Nat → Option Nat

-- A cached composite counts as merged only when its recorded generation is
-- exactly the current document generation.
def isMerged (cache : Cache) (current : Nat) (cid : Nat) : Bool :=
  cache cid == some current

-- An atomic update keeps the newest generation, even for a late writer.
def record (cache : Cache) (generation : Nat) (cid : Nat) : Cache :=
  -- Zero is the first generation; a missing entry still becomes present.
  fun key => if key = cid then some (max generation ((cache key).getD 0)) else cache key

-- A composite recorded at the current generation counts as merged.
theorem recorded_at_current_is_merged (cache : Cache) (generation cid : Nat)
    -- No merge has started in a future generation.
    (bound : (cache cid).getD 0 ≤ generation) :
    isMerged (record cache generation cid) generation cid = true := by
  simp [isMerged, record, Nat.max_eq_left bound]

-- A delayed writer cannot turn a re-synced CID back into a cache miss.
theorem late_record_preserves_hit (cache : Cache) (old current cid : Nat)
    -- The newer entry already exists when the older writer runs.
    (hit : cache cid = some current) (order : old ≤ current) :
    isMerged (record cache old cid) current cid = true := by
  -- The larger generation is the one already cached.
  simp [isMerged, record, hit, Nat.max_eq_right order]

-- A composite recorded before a purge advanced the generation is stale.
theorem older_generation_is_stale (cache : Cache) (old current cid : Nat)
    -- Both the incoming record and any previous record predate the purge.
    (h : old < current) (prior : (cache cid).getD 0 < current) :
    isMerged (record cache old cid) current cid = false := by
  -- The newer of two old generations is still old.
  have stale : max old ((cache cid).getD 0) < current := by omega
  simp [isMerged, record, Nat.ne_of_lt stale]

-- A stale existing entry does not count as merged at the new generation.
theorem stale_entry_does_not_count (cache : Cache) (old current cid : Nat)
    (hEntry : cache cid = some old) (h : old ≠ current) :
    isMerged cache current cid = false := by
  simp [isMerged, hEntry, h]

-- Recording one composite does not change whether another CID counts as merged.
theorem unrelated_entry_survives (cache : Cache) (generation current cid other : Nat)
    (h : cid ≠ other) :
    isMerged (record cache generation other) current cid = isMerged cache current cid := by
  simp [isMerged, record, h]

#print axioms MergedCompositeGeneration.recorded_at_current_is_merged
#print axioms MergedCompositeGeneration.late_record_preserves_hit
#print axioms MergedCompositeGeneration.older_generation_is_stale
#print axioms MergedCompositeGeneration.stale_entry_does_not_count
#print axioms MergedCompositeGeneration.unrelated_entry_survives

end MergedCompositeGeneration
