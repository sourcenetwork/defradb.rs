import Std

/-!
A truncate visits one page of deferred work at a time. Each row has a log
position and names a document. The sweep deletes a visited row only if its
document is gone. The remaining rows, including those past the page, must keep
their keys. The cleanup and the drain group consecutive positions to delete;
a gap must never get folded into a deletion range.

This models `remove_page` in `crates/database/db/src/index/deferred/cleanup.rs`
and `Plan::runs` in `crates/database/db/src/index/deferred/drain.rs`.
-/

namespace IndexMaintenance.Truncate

-- One log row, with its original key and the document it names.
abbrev Row := Nat × Nat

-- The page filters only keys it visited; existence is read in the same transaction.
def sweep (live visited : Nat → Bool) (rows : List Row) : List Row :=
  rows.filter fun row => !visited row.1 || live row.2

-- A row remains at its original position exactly when it was not visited or its document is live.
theorem mem_sweep (live visited : Nat → Bool) (rows : List Row) (row : Row) :
    row ∈ sweep live visited rows ↔
      row ∈ rows ∧ (visited row.1 = false ∨ live row.2 = true) := by
  -- Unfold the filter and read off the two ways it can keep the row.
  simp [sweep]

-- Two pages at the same liveness snapshot delete exactly the missing rows they visit together.
theorem mem_sweep_pages (live first second : Nat → Bool) (rows : List Row) (row : Row) :
    row ∈ sweep live second (sweep live first rows) ↔
      row ∈ sweep live (fun position => first position || second position) rows := by
  -- A live row passes both pages; a missing one must be outside both.
  simp only [mem_sweep]
  cases live row.2 <;> cases first row.1 <;> cases second row.1 <;> simp

-- A range includes both endpoints, matching `truncate_log`.
def covered (position : Nat) : List (Nat × Nat) → Prop
  | [] => False                                              -- No ranges means no covered keys.
  | (start, stop) :: rest =>
    (start ≤ position ∧ position ≤ stop) ∨ covered position rest

-- Each range starts at or before its endpoint.
def ordered : List (Nat × Nat) → Prop
  | [] => True
  | (start, stop) :: rest => start ≤ stop ∧ ordered rest

-- Feed the next position to the last run (the list stores runs newest first).
def addPosition (runs : List (Nat × Nat)) (position : Nat) : List (Nat × Nat) :=
  match runs with
  | [] => [(position, position)]                            -- Start the first range.
  | (start, stop) :: rest =>
    if stop + 1 = position then (start, position) :: rest   -- An adjacent key extends the range.
    else (position, position) :: runs                      -- A gap starts a separate range.

-- Appending a position makes a singleton or extends a well-formed range.
theorem ordered_add (runs : List (Nat × Nat)) (position : Nat) (h : ordered runs) :
    ordered (addPosition runs position) := by
  cases runs with
  | nil => simp [ordered, addPosition]
  | cons run rest =>
    rcases run with ⟨start, stop⟩
    have bounds : start ≤ stop ∧ ordered rest := h
    simp only [addPosition]
    split
    · exact ⟨by omega, bounds.2⟩
    · exact ⟨Nat.le_refl _, h⟩

-- Adding one position adds that key alone, not any position in a gap.
theorem covered_add (runs : List (Nat × Nat)) (position key : Nat) (h : ordered runs) :
    covered key (addPosition runs position) ↔ covered key runs ∨ key = position := by
  -- Inspect the current range and split on adjacency.
  cases runs with
  | nil => simp only [covered, addPosition, or_false, false_or]; omega
  | cons run rest =>
    rcases run with ⟨start, stop⟩
    have startsBeforeEnd : start ≤ stop := h.1
    simp only [addPosition]
    split
    · have extended : (start ≤ key ∧ key ≤ position) ↔
          (start ≤ key ∧ key ≤ stop) ∨ key = position := by omega
      simp [covered, extended, or_assoc, or_left_comm, or_comm]
    · have singleton : (position ≤ key ∧ key ≤ position) ↔ key = position := by omega
      simp [covered, singleton, or_comm]

-- Grouping a whole page removes exactly its positions, even when they are not dense.
theorem covered_grouped (page : List Nat) (runs : List (Nat × Nat)) (key : Nat)
    (h : ordered runs) :
    covered key (page.foldl addPosition runs) ↔ covered key runs ∨ key ∈ page := by
  -- After adding the first position, the remaining page starts with the new ranges.
  induction page generalizing runs with
  | nil => simp
  | cons position rest ih =>
    rw [List.foldl_cons, ih _ (ordered_add runs position h), covered_add runs position key h]
    simp [or_assoc, eq_comm]

/-!
Full-text postings, legacy statistics and statistics shards share a corpus
prefix (`FullTextIndex::prefix_for` in `crates/engine/storage/src/index/fulltext.rs`).
Vector nodes, metadata and training keys share a live epoch, and its pending
rows are removed separately (`KvNodeStore::clear` in
`crates/database/db/src/index/vector/store/kv.rs`). The vector log head is not
content to clear. These are logical namespaces, not serialized byte prefixes.
-/

-- Classify search state without conflating old BM25 statistics with a vector graph.
inductive SearchPart
  | postings | legacyStats | statsShard
  | graph | metadata | trained | pending | pendingHead
  deriving DecidableEq

-- Every modeled key names a collection, an index and a part of that index's state.
structure SearchKey where
  collection : Nat
  index : Nat
  epoch : Nat
  part : SearchPart
  -- A posting, shard, node or pending row keeps its own identity.
  item : Nat

-- The full-text prefix covers exactly the postings and both kinds of statistics.
def SearchPart.inCorpus : SearchPart → Bool
  | .postings | .legacyStats | .statsShard => true
  | _ => false

-- A vector clear includes the epoch's pending rows, but not its log head.
def SearchPart.inEpoch : SearchPart → Bool
  | .graph | .metadata | .trained | .pending => true
  | _ => false

-- Sweep one collection and full-text index, regardless of its key's other fields.
def clearCorpus (collection index : Nat) (keys : List SearchKey) : List SearchKey :=
  keys.filter fun key =>
    !(key.collection == collection && key.index == index && key.part.inCorpus)

-- Sweep one vector epoch of one index and keep every other epoch as it was.
def clearEpoch (collection index epoch : Nat) (keys : List SearchKey) : List SearchKey :=
  keys.filter fun key =>
    !(key.collection == collection && key.index == index && key.epoch == epoch &&
      key.part.inEpoch)

-- Clearing a corpus removes precisely that index's text state, never any vector key.
theorem mem_clearCorpus (collection index : Nat) (keys : List SearchKey) (key : SearchKey) :
    key ∈ clearCorpus collection index keys ↔ key ∈ keys ∧
      ¬ (key.collection = collection ∧ key.index = index ∧ key.part.inCorpus = true) := by
  -- The filter keeps a member only when it fails at least one of the prefix checks.
  by_cases hc : key.collection = collection <;> by_cases hi : key.index = index <;>
    simp [clearCorpus, hc, hi]

-- Clearing a vector epoch removes precisely its graph, metadata, training keys and
-- pending rows, not the log head, corpus keys, or keys for a different epoch.
theorem mem_clearEpoch (collection index epoch : Nat) (keys : List SearchKey) (key : SearchKey) :
    key ∈ clearEpoch collection index epoch keys ↔ key ∈ keys ∧
      ¬ (key.collection = collection ∧ key.index = index ∧ key.epoch = epoch ∧
        key.part.inEpoch = true) := by
  -- The epoch check further narrows the filter to one vector build.
  by_cases hc : key.collection = collection <;> by_cases hi : key.index = index <;>
    by_cases he : key.epoch = epoch <;> simp [clearEpoch, hc, hi, he]

end IndexMaintenance.Truncate
