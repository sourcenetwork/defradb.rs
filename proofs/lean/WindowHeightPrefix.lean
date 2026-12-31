-- Rust: crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_raw_source_samples
-- Rust: crates/database/db/src/downsample/parse.rs group_commit_values_by_height
-- Rust: crates/database/db/src/downsample/execute.rs process_source_doc_for_plan
namespace WindowHeightPrefix

-- Two readings arrive in commit order. If the first belongs to tomorrow
-- and the second to today, saving today's height would skip tomorrow.
-- Check bucket order before publishing any part of this refresh.

def ordered (buckets : List Nat) : Bool := -- read the samples by increasing commit height
  match buckets with -- look at adjacent bucket starts, not individual timestamps
  | [] | [_] => true -- an empty or singleton history has no reversal
  | a :: b :: rest => decide (a ≤ b) && ordered (b :: rest) -- the next bucket cannot go backwards

-- A valid history has an ordered first pair and a valid remaining history.
theorem orderedPair (a b : Nat) (rest : List Nat) : -- a high cursor must consume a prefix
    ordered (a :: b :: rest) = true ↔ a ≤ b ∧ ordered (b :: rest) = true := by -- every adjacent pair is ordered
  simp [ordered] -- expose exactly one comparison

-- Moving to an earlier bucket invalidates the whole pending history.
theorem reverse (a b : Nat) (rest : List Nat) (h : b < a) : -- the earlier commit would be lost
    ordered (a :: b :: rest) = false := by -- refuse before applying any cutoff
  simp [ordered, Nat.not_le.mpr h] -- no later reading can repair the reversal

-- Two readings in the same bucket impose no extra order on each other.
theorem sameBucket (a : Nat) (rest : List Nat) : -- samples within a bucket can arrive in either order
    ordered (a :: a :: rest) = ordered (a :: rest) := by -- equality adds no restriction
  simp [ordered] -- adjacent equal starts pass

-- When a bucket closes, every preceding bucket in an accepted history is already closed.
theorem closedPrefix (a b through : Nat) (rest : List Nat) -- a cutoff closes the later bucket
    (h : ordered (a :: b :: rest) = true) (closed : b + 1 ≤ through) : -- the refresh accepted the history
    a + 1 ≤ through := by -- the earlier commit cannot be left open
  have ab := ((orderedPair a b rest).mp h).1 -- recover the ordering guard
  omega -- both buckets have the same width

end WindowHeightPrefix
