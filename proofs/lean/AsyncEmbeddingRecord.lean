/-!
# AsyncEmbeddingRecord: a queued embedding keeps its identity and compare guard

The story, in plain words. A write that defers an embedding stores a queue
record. Later, a drain reads the record, reads the current document, asks the
provider, and writes the vector only if the document still has the vector the
record expected. The record must keep the collection, document, field,
provider settings, expected vector, creator and encryption policy unchanged
when it is stored and read again. Otherwise a restart could embed the wrong
field, ask the wrong provider, or write over a vector the caller supplied.

The Rust queue record is JSON with named fields. This model writes those
fields in one fixed ordered list and reads them back. Optional values are
modelled with the empty string, which is outside the values the code stores
for these fields.

What must never happen: a record reads back with a different field value, and
an answer prepared for an older expected vector is allowed to write after the
current vector changed.

Rust anchors:
  crates/database/db/src/search/async_embedding/record.rs PendingEmbedding,
  encode, decode;
  crates/database/db/src/search/async_embedding/drain.rs prepare, write_vector.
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
  deriving DecidableEq, Repr

-- Write the record as its fields in a fixed order.
def encode (r : Record) : List String :=
  [ r.collection, r.docId, r.field, r.provider, r.url, r.model,
    r.expectedVector, r.creator, r.encryptDoc, r.encryptFields ]

-- Read exactly that fixed order; any other list is not a record.
def decode : List String → Option Record
  | [collection, docId, field, provider, url, model, expectedVector, creator,
     encryptDoc, encryptFields] =>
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
      }
  | _ => none

-- Promise: every field of a record reads back unchanged.
theorem decode_encode (r : Record) : decode (encode r) = some r := by
  -- Both definitions spell the same ten fields in the same order.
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

end AsyncEmbeddingRecord
