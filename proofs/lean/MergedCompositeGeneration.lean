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
merged, and recording another composite leaves unrelated entries unchanged.

Rust owners: crates/database/db/src/database/mod.rs
`DB::merged_composite_generation` and
`DB::invalidate_merged_composites_on_commit`;
crates/database/db/src/merge/merge_handler/composite.rs
`DbMergeHandler::has_merged_composite`;
crates/database/db/src/merge/merge_handler/mod.rs
`DbMergeHandler::record_merged_composites` and `MergedComposites`.
-/

namespace MergedCompositeGeneration

-- A cache maps each composite CID to the document generation in which that
-- CID was merged, or `none` when it has no entry.
abbrev Cache := Nat → Option Nat

-- A cached composite counts as merged only when its recorded generation is
-- exactly the current document generation.
def isMerged (cache : Cache) (current : Nat) (cid : Nat) : Bool :=
  cache cid == some current

-- Record a composite as merged at the generation in which its merge began.
def record (cache : Cache) (generation : Nat) (cid : Nat) : Cache :=
  fun key => if key = cid then some generation else cache key

-- A composite recorded at the current generation counts as merged.
theorem recorded_at_current_is_merged (cache : Cache) (generation cid : Nat) :
    isMerged (record cache generation cid) generation cid = true := by
  simp [isMerged, record]

-- A composite recorded before a purge advanced the generation is stale.
theorem older_generation_is_stale (cache : Cache) (old current cid : Nat)
    (h : old ≠ current) :
    isMerged (record cache old cid) current cid = false := by
  simp [isMerged, record, h]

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
#print axioms MergedCompositeGeneration.older_generation_is_stale
#print axioms MergedCompositeGeneration.stale_entry_does_not_count
#print axioms MergedCompositeGeneration.unrelated_entry_survives

end MergedCompositeGeneration
