-- Rust: crates/database/db/src/read/index_order.rs collect_with_limit
-- Rust: crates/database/db/src/read/doc/index_scan.rs get_by_index_scan_with_budget
-- Rust: crates/database/db/src/read/lensed/autocommit/scan.rs get_by_index_scan_inner
-- Rust: crates/database/db/src/read/lensed/fetcher/scan.rs get_by_index_scan_inner
namespace DistinctScanPage

-- A has two index entries and B has one. A two-document page must keep
-- reading until it sees B; the index statistics still count both A keys.
def step (id : Nat) (qualifies : Bool) (seen : List Nat) : List Nat := -- Record qualifying documents in their first-seen order.
  if qualifies && !(seen.contains id) then seen ++ [id] else seen -- first matching entry only

theorem duplicate (id : Nat) (seen : List Nat) (prior : id ∈ seen) : -- An additional matching key for an admitted ID is free.
    step id true seen = seen := by -- The page retains its prior contents.
  simp [step, prior]                       -- no slot spent for another key

theorem rejected (id : Nat) (seen : List Nat) : step id false seen = seen := by -- A filtered key cannot consume its document.
  simp [step]                              -- another key for this ID may still qualify

theorem next (id : Nat) (seen : List Nat) (fresh : id ∉ seen) : -- A new matching ID contributes exactly one row.
    step id true seen = seen ++ [id] := by -- It comes after every earlier match.
  simp [step, fresh]                       -- keep encounter order after skipping duplicates

end DistinctScanPage
