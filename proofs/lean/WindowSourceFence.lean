-- Rust: crates/database/db/src/downsample/execute.rs latest_doc_priority_in, refresh_source, process_source_doc_for_plan, write
namespace WindowSourceFence

-- The first sample is 2. A second sample of 3 can arrive before the
-- window is published. Replaying just the old write loses 3: replay has to
-- read the current source and fold the whole open bucket again.
structure Source where -- The validated heads identify one snapshot.
  heads : Nat                          -- identity of this document's head set
  samples : List Nat                   -- all accepted samples in the open bucket

def summary (s : Source) := (s.samples.length, s.samples.sum) -- visible count and sum

def attempt (read current : Source) : Option (Nat × Nat) := -- Try to publish the fold from the read snapshot.
  if read.heads = current.heads then some (summary read) else none -- conflict, not a write

-- Equal validated heads identify the same source history for this bucket.
theorem publish (read current : Source) (out : Nat × Nat) -- A successful publication must equal the current fold.
    (stable : read.heads = current.heads → read.samples = current.samples) -- The head set fixes the accepted samples.
    (wrote : attempt read current = some out) : out = summary current := by -- Assume the store let this attempt publish.
  unfold attempt at wrote              -- split on the store's validation result
  split at wrote -- Consider success and conflict separately.
  next h => -- The source heads still match.
    have eq := Option.some.inj wrote    -- extract the proposed answer
    rw [← eq]                          -- replace it by the read snapshot's fold
    simp [summary, stable h]           -- the validated snapshot is current
  next => contradiction                -- a conflict cannot publish

-- After a competing commit, a fresh read includes the accepted suffix.
theorem replay (head : Nat) (before added : List Nat) : -- Retry after the competing append.
    let fresh : Source := ⟨head, before ++ added⟩ -- Take the complete source, not just the suffix.
    attempt fresh fresh = some (before.length + added.length, before.sum + added.sum) := by -- A fresh fold includes both parts once.
  simp [attempt, summary]                -- length distributes over concatenation
  induction before with -- Add each original sample back to the new suffix.
  | nil => simp                          -- only the new samples remain
  | cons _ _ ih => simp [ih, Nat.add_assoc] -- include the first value exactly once

end WindowSourceFence
