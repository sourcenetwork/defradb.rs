/-!
A reader asks for the documents in an earlier collection snapshot.
An unreadable head, linked member or replay must never silently shrink the answer or publish partial rows.
Filtering must not reload an excluded row, and genuine absence must stay distinct from a read failure.

Rust: crates/database/db/src/read/versioned.rs
`get_documents_at_collection_cid`, `find_block`
-/
namespace SnapshotReadFailure -- Read failures cannot silently shrink a snapshot.

-- Two documents belong to the snapshot. A read failure must not look like a request for just one of them.
def snapshot (head member replay restricted : Bool) : Option (List Nat) := -- Build a two-member collection at a particular commit.
  if head && member then -- The head and linked document must first be read successfully.
    if restricted then some [2] -- A selector can exclude the first member before replay.
    else if replay then some [1, 2] else none -- Reading all members requires the first member’s history.
  else none -- Failed discovery cannot yield a shortened result.

-- An unrestricted successful read keeps all discovered members.
theorem complete (h m r : Bool) (rows : List Nat) (ok : snapshot h m r false = some rows) : -- Assume an unrestricted request returned rows.
    rows = [1, 2] := by -- Both original members must be present.
  cases h <;> cases m <;> cases r <;> simp [snapshot] at ok -- Check all combinations of read success.
  exact ok.symm -- Only the complete case can succeed.

-- Filtering a member out before replay avoids its unnecessary read.
theorem restricted (r : Bool) : snapshot true true r true = some [2] := rfl -- The selected member needs no replay of the excluded one.

-- One failed required read prevents publication of a partial snapshot.
theorem noLoss (h m r : Bool) (bad : (h && m && r) = false) : -- Suppose any required read fails.
    snapshot h m r false = none := by cases h <;> cases m <;> cases r <;> simp_all [snapshot] -- No partial result can be returned.

end SnapshotReadFailure -- End the snapshot read errors model.
