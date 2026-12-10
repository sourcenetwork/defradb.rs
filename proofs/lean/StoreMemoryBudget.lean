/-!
# StoreMemoryBudget: a store memory budget holds regolith's own memory bound

The story, in plain words. An operator gives a store one memory budget, in
bytes. The store gives half of it to the block cache and the other half to the
memtables. regolith documents how much its memtables may take: with `M` write
buffers of `W` bytes and arena chunks of at most `c` bytes, at most
`2 * M * (W + c) + M * W`. A budget pins `M` to 2, so the memtables take at
most `6 * W + 4 * c`, and each write buffer gets the memtable half less
`4 * c`, divided by six, but never more than 64 MiB. An operator may also name
the cache and write-buffer sizes themselves; the store refuses those unless
the cache and the memtable bound fit the budget.

What must never happen:
* the block cache plus regolith's memtable bound asks for more memory than the
  operator's budget, for the automatic split or for sizes the store accepted.

The last theorem is the planted bug this model guards against: the earlier
split, which counted six bare write buffers of a sixteenth of the budget and
no arena chunks, exceeds regolith's bound at the 16 MiB minimum.

Rust anchors: `MemoryBudget::of`, `memtable_bound` and
`StoreTuning::validate_for` in
`crates/engine/storage/src/backends/regolith/tuning.rs`.
-/

namespace StoreMemoryBudget

-- The smallest store memory budget, in bytes (16 MiB).
def minBudget : Nat := 16 * 1024 * 1024

-- The largest write buffer the automatic split creates, in bytes (64 MiB).
def maxWriteBuffer : Nat := 64 * 1024 * 1024

-- The write buffers a budget pins regolith to (`max_write_buffer_number`).
def budgetWriteBuffers : Nat := 2

-- regolith's memtable bound for `m` write buffers of `w` bytes and arena
-- chunks of at most `c` bytes.
def memtableBound (w c m : Nat) : Nat :=
  -- At most 2m arenas of w + c, and a pool parking m * w.
  2 * m * (w + c) + m * w

-- The block-cache share: half of the budget.
def blockCache (budget : Nat) : Nat :=
  -- Half, rounded down.
  budget / 2

-- One write buffer's share: the memtable half less 2m chunks, over 3m, capped.
def writeBuffer (budget c : Nat) : Nat :=
  -- (rest - 4c) / 6 for m = 2, never past 64 MiB.
  min ((budget - blockCache budget - 2 * budgetWriteBuffers * c) / (3 * budgetWriteBuffers))
    maxWriteBuffer

-- Memory the automatic split may take: the cache and the memtable bound.
def reserved (budget c : Nat) : Nat :=
  -- The cache plus what the memtables may take with that write buffer.
  blockCache budget + memtableBound (writeBuffer budget c) c budgetWriteBuffers

-- Promise: when four arena chunks fit the memtable half, the automatic split
-- takes no more than the budget.
theorem split_fits (budget c : Nat)
    -- Four chunks fit the memtable half (true at the minimum, see below).
    (hc : 4 * c ≤ budget - budget / 2) :
    -- The split fits the budget.
    reserved budget c ≤ budget := by
  -- Expand the definitions to arithmetic on the budget and the chunk.
  unfold reserved memtableBound writeBuffer blockCache budgetWriteBuffers
  -- The capped share is at most the uncapped one.
  have hmin := Nat.min_le_left ((budget - budget / 2 - 2 * 2 * c) / (3 * 2)) maxWriteBuffer
  -- Six times a sixth is at most the whole.
  have hdiv := Nat.div_mul_le_self (budget - budget / 2 - 2 * 2 * c) (3 * 2)
  -- Linear arithmetic closes it.
  omega

-- Promise: four 1 MiB server arena chunks fit the memtable half of the
-- minimum budget, so `split_fits` covers every accepted server budget's
-- smallest case (embedded chunks are smaller still).
theorem server_minimum_fits :
    -- 4 MiB of chunks against the 8 MiB memtable half.
    4 * (1024 * 1024) ≤ minBudget - minBudget / 2 := by
  -- Concrete numbers.
  decide

-- The check `StoreTuning::validate_for` makes of explicit sizes: a budget at
-- least the minimum, a positive write buffer, and the cache plus the memtable
-- bound within it.
def accepted (budget c cache w : Nat) : Bool :=
  -- All three conditions must hold.
  decide (minBudget ≤ budget) && decide (0 < w) &&
    decide (cache + memtableBound w c budgetWriteBuffers ≤ budget)

-- Promise: explicit sizes the store accepted fit the budget.
theorem accepted_fits (budget c cache w : Nat)
    -- The check accepted them.
    (h : accepted budget c cache w = true) :
    -- The cache and the memtable bound fit.
    cache + memtableBound w c budgetWriteBuffers ≤ budget := by
  -- The second conjunct is the bound.
  simp [accepted] at h
  exact h.2

-- Promise: a zero write buffer is refused before the store opens.
theorem a_budget_that_leaves_no_write_buffer_is_refused (budget c cache : Nat) :
    -- No budget, chunk size or cache size makes a zero write buffer accepted.
    accepted budget c cache 0 = false := by
  -- A zero write buffer fails the positive-size condition.
  simp [accepted]

-- The planted bug: the earlier split gave each write buffer a sixteenth of
-- the budget and counted no arena chunks. At the 16 MiB minimum, with the
-- server's 1 MiB chunks, regolith's bound for that split exceeds the budget.
theorem old_split_exceeds_regolith_bound :
    -- Cache plus the bound for a 1 MiB write buffer and 1 MiB chunks.
    blockCache minBudget
      + memtableBound (min (minBudget / 16) maxWriteBuffer) (1024 * 1024) budgetWriteBuffers
      > minBudget := by
  -- 8 MiB + 6 MiB + 4 MiB = 18 MiB > 16 MiB.
  decide

end StoreMemoryBudget
