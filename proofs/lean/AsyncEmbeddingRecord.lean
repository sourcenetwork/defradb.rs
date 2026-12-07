/-!
# AsyncEmbeddingRecord: a queued embedding keeps its identity and compare guard

The story, in plain words. A write that defers an embedding stores a queue
record. Later, a drain reads the record, reads the current document, asks the
provider, and writes the vector only if the document still has the vector the
record expected. The record must keep the collection, document, field,
provider settings, expected vector, creator, encryption policy, failure count
and retry time unchanged when it is stored and read again. Otherwise a restart could embed the wrong
field, ask the wrong provider, or write over a vector the caller supplied.

The Rust queue record is JSON with named fields. This model writes those
fields in one fixed ordered list and reads them back. Optional values are
modelled with the empty string, which is outside the values the code stores
for these fields.

A record that failed waits before it is asked again: one second after its
first failure, doubling with each failure, and never longer than 128 seconds.

What must never happen: a record reads back with a different field value; an
answer prepared for an older expected vector is allowed to write after the
current vector changed; or a retry delay grows without bound.

Rust anchors:
  crates/database/db/src/search/async_embedding/record.rs PendingEmbedding,
  encode, decode;
  crates/database/db/src/search/async_embedding/drain.rs prepare, write_vector;
  crates/database/db/src/search/async_embedding/backlog.rs retry_level,
  retry_delay.
-/

namespace AsyncEmbeddingRecord

-- One durable queue record, with optional fields represented by "".
structure Record where
  -- The collection whose document is owed a vector.
  collection : String
  -- The document ID.
  docId : String
  -- The vector field to write.
  field : String
  -- The provider and its resolved endpoint settings.
  provider : String
  url : String
  model : String
  -- The vector value the write left in place, or "" for absent.
  expectedVector : String
  -- The creator the follow-up write acts as, or "" for none.
  creator : String
  -- Whether the whole document was encrypted.
  encryptDoc : String
  -- The comma-joined field-encryption list, or "".
  encryptFields : String
  -- How many times asking for this record failed.
  failures : Nat
  -- When the record may be asked again, in microseconds of the drain's clock.
  notBefore : Nat
  deriving DecidableEq, Repr

-- Write the record as its text fields in a fixed order, then its two counts.
def encode (r : Record) : List String × Nat × Nat :=
  ([ r.collection, r.docId, r.field, r.provider, r.url, r.model,
     r.expectedVector, r.creator, r.encryptDoc, r.encryptFields ],
   r.failures, r.notBefore)

-- Read exactly that fixed order; any other list is not a record.
def decode : List String × Nat × Nat → Option Record
  | ([collection, docId, field, provider, url, model, expectedVector, creator,
     encryptDoc, encryptFields], failures, notBefore) =>
      some {
        collection := collection
        docId := docId
        field := field
        provider := provider
        url := url
        model := model
        expectedVector := expectedVector
        creator := creator
        encryptDoc := encryptDoc
        encryptFields := encryptFields
        failures := failures
        notBefore := notBefore
      }
  | _ => none

-- Promise: every field of a record reads back unchanged.
theorem decode_encode (r : Record) : decode (encode r) = some r := by
  -- Both definitions spell the same ten text fields and two counts in the
  -- same order.
  cases r
  rfl

-- Whether an answer prepared for `expected` may write over `current`.
def canWrite (expected current : String) : Bool :=
  current == expected

-- Promise: when the current vector differs from the expected one, the answer
-- is refused rather than overwriting the current value.
theorem changed_vector_blocks_write (expected current : String)
    (changed : current ≠ expected) : canWrite expected current = false := by
  -- Boolean equality is false exactly when the strings differ.
  simpa [canWrite] using (beq_eq_false_iff_ne.mpr changed)

-- Promise: when the current vector still equals the expected one, the answer
-- is allowed to write.
theorem unchanged_vector_allows_write (expected current : String)
    (same : current = expected) : canWrite expected current = true := by
  -- Substitute the equal current value into the comparison.
  subst current
  simp [canWrite]

-- The number of retry levels: a record that failed n times waits at level n,
-- and from the last level on at the last level.
def retryLevels : Nat := 8

-- The level a record that failed `failures` times waits at: at least 1, at
-- most `retryLevels`.
def retryLevel (failures : Nat) : Nat :=
  min (max failures 1) retryLevels

-- The delay in seconds before a record that failed `failures` times is asked
-- again: 1 at level 1, doubling with each level.
def retryDelay (failures : Nat) : Nat :=
  2 ^ (retryLevel failures - 1)

-- Promise: no retry delay is longer than 128 seconds.
theorem retryDelay_bounded (failures : Nat) : retryDelay failures ≤ 128 := by
  -- The level is at most 8, so the exponent is at most 7.
  unfold retryDelay retryLevel retryLevels
  have h : min (max failures 1) 8 - 1 ≤ 7 := by omega
  calc 2 ^ (min (max failures 1) 8 - 1) ≤ 2 ^ 7 := Nat.pow_le_pow_right (by decide) h
    _ = 128 := by decide

-- Promise: one more failure never shortens the delay.
theorem retryDelay_monotone (failures : Nat) :
    retryDelay failures ≤ retryDelay (failures + 1) := by
  -- A higher failure count gives a level at least as high.
  unfold retryDelay retryLevel retryLevels
  apply Nat.pow_le_pow_right (by decide)
  omega

-- Promise: below the last level, each failure doubles the delay.
theorem retryDelay_doubles (failures : Nat) (h1 : 1 ≤ failures) (h2 : failures < 8) :
    retryDelay (failures + 1) = 2 * retryDelay failures := by
  -- Both levels are the failure counts themselves, one apart.
  unfold retryDelay retryLevel retryLevels
  have a : min (max (failures + 1) 1) 8 - 1 = (min (max failures 1) 8 - 1) + 1 := by omega
  rw [a, Nat.pow_succ]
  omega

end AsyncEmbeddingRecord
