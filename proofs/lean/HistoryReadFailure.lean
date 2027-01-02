/-!
A reader follows a document’s earlier commits to recover its fields.
A failed read or invalid block must never erase an older value, look like a missing block
or be mistaken for pruning. Only confirmed absence with index evidence means pruning.

Rust: crates/database/db/src/read/versioned.rs
`collect_blocks_to_genesis`, `collect_history`, `find_block`, `refuse_pruned`
-/
namespace HistoryReadFailure -- Missing blocks and failed reads have different replay outcomes.

-- The city is in an older commit. Losing access to it must not silently remove the city from a newer row.
inductive Read where -- A single ancestor lookup has three distinct outcomes.
  | found | absent | failed -- Bytes found, no block, or a read failure.
  deriving DecidableEq -- Compare lookup outcomes directly.

inductive Outcome where -- Classify how replay may continue.
  | complete | skipped | pruned | refused -- Use the value, skip it, report pruning or stop on error.
  deriving DecidableEq -- Each outcome can be checked for equality.

def visit (indexed : Bool) : Read → Outcome -- The index tells whether a missing ancestor was pruned.
  | .found => .complete -- A present block contributes its field.
  | .absent => if indexed then .pruned else .skipped -- Only absent bytes can take a missing-block path.
  | .failed => .refused -- An error is never an empty contribution.

-- Both indexed and unindexed failures stop replay.
theorem failed (indexed : Bool) : visit indexed .failed = .refused := rfl -- The index cannot turn a failed read into absence.

-- Only confirmed absence with index evidence counts as pruning.
theorem pruned (r : Read) (indexed : Bool) : -- Consider every lookup and index state.
    visit indexed r = .pruned ↔ r = .absent ∧ indexed = true := by -- Pruning requires both absence and index evidence.
  cases r <;> cases indexed <;> simp [visit] -- Enumerate all six cases.

-- A walk may skip a missing block but never a failed read.
theorem skipped (r : Read) (indexed : Bool) (h : visit indexed r = .skipped) : -- Assume the walk skipped an ancestor.
    r = .absent := by cases r <;> simp_all [visit] -- Only a genuinely absent block could have been skipped.

end HistoryReadFailure -- End the ancestor read errors model.
