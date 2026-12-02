-- A receiver checks a replay's candidate before making it durable. A refusal
-- tells the caller why and keeps the transaction from publishing its writes.
-- The compared fields are every field but the vectors: a vector may come
-- later than its chunk, and check_vector_delta decides on it alone.
-- Models check_chunk_merge in crates/database/db/src/chunk/guard.rs for an
-- existing chunk, at the replay_in_txn call in crates/database/db/src/merge/merge_handler/parked.rs.
namespace ParkedChunkGuard -- Keep the chunk check separate from other models.
inductive Refusal where -- Name the possible reasons for refusing a candidate.
  | changed | hashMismatch | notText -- Match the Rust error variants.
inductive TextPair where -- Summarize the text and hash without modeling hashing.
  | matched | mismatched | absent | malformed -- Both absent differs from just one missing.
def replay (old candidate : Nat) (pair : TextPair) (encrypted : Bool) : -- Inspect the proposed chunk.
    Except Refusal Nat := -- Numbers identify the projection of fields the check compares.
  if old ≠ candidate then .error .changed -- Changes win over any format error.
  else match pair with -- Only an unchanged projection reaches the shape checks.
    | .matched => .ok candidate -- A matching pair is enough; the vector may come later.
    | .mismatched => .error .hashMismatch -- Encryption never excuses a bad hash.
    | .absent => if encrypted then .ok candidate else .error .notText -- Only encryption excuses both missing.
    | .malformed => .error .notText -- Encryption never excuses an invalid pair.

-- Every change is refused, even if the candidate is encrypted or malformed.
theorem changed_refused (old candidate : Nat) (pair : TextPair) (encrypted : Bool) -- Allow any input shape.
    (changed : old ≠ candidate) : replay old candidate pair encrypted = .error .changed := by -- Expect the change error.
  simp [replay, changed] -- The comparison returns before the shape checks.

-- The encrypted argument alone decides whether both missing strings are allowed.
theorem absent_pair (old : Nat) (encrypted : Bool) : -- Text and hash both missing.
    replay old old .absent encrypted = -- Keep the checked fields equal.
      (if encrypted then .ok old else .error .notText) := by -- Publish only on the encrypted path.
  simp [replay] -- Equality reaches the missing-pair branch.

-- Matching strings are accepted whether or not the chunk holds a vector yet.
theorem matched_pair (old : Nat) (encrypted : Bool) : -- A matching hash is enough.
    replay old old .matched encrypted = .ok old := by -- Accept the unchanged chunk.
  simp [replay] -- Equality reaches the matched branch.

-- Bad hashes and malformed pairs fail even when all compared fields agree.
theorem invalid_pair (old : Nat) (encrypted : Bool) : -- No key can repair either error.
    replay old old .mismatched encrypted = .error .hashMismatch ∧ -- Test the hash mismatch.
    replay old old .malformed encrypted = .error .notText := by -- Test a broken pair.
  simp [replay] -- Neither branch can consult the encryption exception.
end ParkedChunkGuard -- End the chunk check contract.
