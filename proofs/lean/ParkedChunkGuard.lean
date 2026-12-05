-- A receiver checks a replay's candidate before making it durable. A refusal
-- tells the caller why and keeps the transaction from publishing its writes.
-- Models check_chunk_merge in crates/database/db/src/chunk/guard.rs for an
-- existing chunk, at the replay_in_txn call in crates/database/db/src/merge/merge_handler/parked.rs.
namespace ParkedChunkGuard -- Keep the chunk check separate from other models.
inductive Refusal where -- Name the possible reasons for refusing a candidate.
  | changed | hashMismatch | noVector | notText -- Match the Rust error variants.
inductive TextPair where -- Summarize the text and hash without modeling hashing.
  | matched | mismatched | absent | malformed -- Both absent differs from just one missing.
def replay (old candidate : Nat) (pair : TextPair) (vectorPresent encrypted : Bool) : -- Inspect the proposed chunk.
    Except Refusal Nat := -- Numbers identify the projection of fields the check compares.
  if old ≠ candidate then .error .changed -- Changes win over any format error.
  else match pair with -- Only an unchanged projection reaches the shape checks.
    | .matched => if vectorPresent || encrypted then .ok candidate else .error .noVector -- A clear chunk needs its vector.
    | .mismatched => .error .hashMismatch -- Encryption never excuses a bad hash.
    | .absent => if encrypted then .ok candidate else .error .notText -- Only encryption excuses both missing.
    | .malformed => .error .notText -- Encryption never excuses an invalid pair.

-- Every change is refused, even if the candidate is encrypted or malformed.
theorem changed_refused (old candidate : Nat) (pair : TextPair) (vectorPresent encrypted : Bool) -- Allow any input shape.
    (changed : old ≠ candidate) : replay old candidate pair vectorPresent encrypted = .error .changed := by -- Expect the change error.
  simp [replay, changed] -- The comparison returns before the shape checks.

-- The encrypted argument alone decides whether both missing strings are allowed.
theorem absent_pair (old : Nat) (vectorPresent encrypted : Bool) : -- The vector may also be missing.
    replay old old .absent vectorPresent encrypted = -- Keep the checked fields equal.
      (if encrypted then .ok old else .error .notText) := by -- Publish only on the encrypted path.
  simp [replay] -- Equality reaches the missing-pair branch.

-- Matching strings need a vector only on a clear chunk.
theorem matched_pair (old : Nat) (vectorPresent encrypted : Bool) : -- A matching hash alone may not suffice.
    replay old old .matched vectorPresent encrypted = -- Keep the checked fields equal.
      (if vectorPresent || encrypted then .ok old else .error .noVector) := by -- Demand a vector only if clear.
  simp [replay] -- Equality reaches the vector check.

-- Bad hashes and malformed pairs fail even when all compared fields agree.
theorem invalid_pair (old : Nat) (vectorPresent encrypted : Bool) : -- No vector or key can repair either error.
    replay old old .mismatched vectorPresent encrypted = .error .hashMismatch ∧ -- Test the hash mismatch.
    replay old old .malformed vectorPresent encrypted = .error .notText := by -- Test a broken pair.
  simp [replay] -- Neither branch can consult the encryption exception.
end ParkedChunkGuard -- End the chunk check contract.
