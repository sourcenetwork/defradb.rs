-- A caller can ask for version counts alongside the byte counts. Turning that
-- option on adds those counts while retaining the same byte totals.
-- Rust: crates/database/db/src/database/storage_stats.rs collect, ByteCounts::record.

-- Each entry contributes the number of bytes in its key and value.
abbrev Entry := Nat × Nat

-- Each entry adds one key and the byte lengths to their respective totals.
def tally (entries : List Entry) : Nat × Nat × Nat :=
  entries.foldl (fun (keys, keyBytes, valueBytes) (key, value) =>
    (keys + 1, keyBytes + key, valueBytes + value)) (0, 0, 0)

-- The version option controls only the optional part of the report.
def report (entries : List Entry) (countVersions : Bool) (versions : Nat) :
    (Nat × Nat × Nat) × Option Nat :=
  (tally entries, if countVersions then some versions else none)

-- Enabling version counts leaves all byte totals the same.
theorem version_counts_preserve_totals (entries : List Entry) (versions : Nat) :
    (report entries true versions).1 = (report entries false versions).1 := rfl

-- The optional count is present exactly when the caller asks for it.
theorem version_counts_follow_option (entries : List Entry) (enabled : Bool) (versions : Nat) :
    (report entries enabled versions).2.isSome = enabled := by
  -- Both options reduce to the corresponding value of the request flag.
  cases enabled <;> rfl

-- For one field, each document's count contributes to the sum and maximum.
def aggregateVersions (counts : List Nat) (totals : Nat × Nat) : Nat × Nat :=
  counts.foldl (fun (sum, most) count => (sum + count, max most count)) totals

-- Combining the two passes over the counts preserves the sum and maximum.
theorem combined_version_counts (counts : List Nat) (sum most : Nat) :
    aggregateVersions counts (sum, most) =
      (counts.foldl (· + ·) sum, counts.foldl max most) := by
  -- Both calculations start with the same totals and apply the same step.
  induction counts generalizing sum most with
  | nil => rfl
  | cons count rest next =>
    exact next (sum + count) (max most count)
