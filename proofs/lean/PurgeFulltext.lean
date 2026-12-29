-- One document with nonempty text can leave search by delete or by purge.
-- Its text survives delete for history, but its statistics must leave just once.
-- Rust: crates/database/db/src/collection/index.rs delete_with_indexes_checked, set_deletion_marker, legacy_cleanup_pending, indexed_document.
-- Rust: crates/database/db/src/collection/ops/purge.rs purge_rows.
-- Rust: crates/engine/storage/src/index/fulltext.rs FullTextIndex::delete.
namespace PurgeFulltext -- Keep this model separate from other index rules.

structure Corpus where -- Totals are signed, just like the index deltas.
  docs : Int -- Count of indexed documents.
  tokens : Int -- Sum of field lengths.
  deriving DecidableEq -- Compare both totals in examples.

inductive Row where -- Visibility and index ownership are different.
  | live (length : Nat) -- This text still counts, even if analysis left zero terms.
  | marked (length : Nat) -- Truncate hid this text but left it counted.
  | deleted (length : Nat) -- Logical deletion removed its contribution.
  | absent -- Purge has removed even the mapping.
  deriving DecidableEq -- Compare the physical state as well as the index.

def remove (c : Corpus) (n : Nat) : Corpus := -- Removing postings also sends two deltas.
  ⟨c.docs - 1, c.tokens - n⟩ -- One fewer row and all its tokens gone.

def delete (c : Corpus) (n : Nat) : Row × Corpus := -- Delete a live row.
  (.deleted n, remove c n) -- Keep the bytes but remove their index contribution.

def mark (row : Row) : Row := -- Truncate hides values before its cleanup transaction.
  match row with -- The first deletion marker determines what is owed.
  | .live n => .marked n -- The index entries are still present.
  | other => other -- Leave any existing marker alone.

def purge (state : Row × Corpus) : Row × Corpus := -- Remove any remaining index contribution.
  match state with -- All found rows lose their physical storage.
  | (.live n, c) | (.marked n, c) => (.absent, remove c n) -- Still counted.
  | (_, c) => (.absent, c) -- A deleted or missing row has nothing left to subtract.

def add (rest : Corpus) (n : Nat) : Corpus := -- Include the target with the other rows.
  ⟨rest.docs + 1, rest.tokens + n⟩ -- Saving nonempty text adds one row and its length.

-- Purging a live row leaves exactly the other rows' statistics.
theorem purge_live (rest : Corpus) (n : Nat) : -- For any corpus and field length,
    purge (.live n, add rest n) = (.absent, rest) := by -- compare both totals.
  simp [purge, add, remove] -- The negative deltas cancel the positive ones.

-- A purge after delete gives that same result, including the physical removal.
theorem purge_deleted (rest : Corpus) (n : Nat) : -- Start with both contributions.
    purge (delete (add rest n) n) = (.absent, rest) := by -- The retained bytes go too.
  exact purge_live rest n -- Both paths subtract exactly once.

-- Even after an interrupted truncate and a retry, purge pays exactly what is owed.
theorem purge_marked (row : Row) (c : Corpus) : -- Cover live, deleted and missing targets.
    purge (mark (mark row), c) = purge (row, c) := by -- Neither marking pass changes totals.
  cases row <;> rfl -- The live and marked cases need the same subtraction.

-- In an old store only a completed logical delete published a tombstone.
def legacy (length : Nat) (tombstone : Bool) : Row := -- Decode the shared marker.
  if tombstone then .deleted length else .marked length -- No posting lookup is needed.

-- A stop-word-only value still contributes one document when its length is zero.
theorem purge_legacy (rest : Corpus) (n : Nat) (deleted : Bool) : -- Include both histories.
    purge (legacy n deleted, if deleted then rest else add rest n) = (.absent, rest) := by
  cases deleted -- A truncate left the row counted; a delete did not.
  · exact purge_live rest n -- Pay the outstanding contribution once.
  · rfl -- Do not charge the already completed deletion.

-- Repeating any purge has no further effect.
theorem purge_again (state : Row × Corpus) : -- Start even with an unknown DocID.
    purge (purge state) = purge state := by -- The second lookup finds nothing.
  rcases state with ⟨row, c⟩ -- Inspect the row independently of the totals.
  cases row <;> rfl -- No branch leaves a row behind.

-- Ignoring the marker in a two-row corpus makes search see zero documents.
theorem double_removal : -- Two one-token documents start indexed.
    remove (delete ⟨2, 2⟩ 1).2 1 = ⟨0, 0⟩ ∧ -- The broken purge subtracts the same text again.
    purge (delete ⟨2, 2⟩ 1) = (.absent, ⟨1, 1⟩) := by -- The guarded purge keeps the survivor.
  decide -- Evaluate both paths on these exact totals.

end PurgeFulltext -- End the accounting rules.
