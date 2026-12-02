-- Two callers see a missing relationship and prepare the same write. The
-- first commit installs the tuple. The other commit rejects the stale read
-- and the retry sees the tuple, reports that it existed, and writes nothing.
-- Corresponds to RelationshipWrite::run in crates/entry-points/defra-node/src/acp_ops/transactional/write.rs
-- and add_relationship in crates/engine/acp/src/zanzibar/acp/document_acp.rs.
namespace RelationshipAddRetry

-- An attempt records its reply and any tuple it would write at commit.
structure Attempt where
  existedAlready : Bool -- What the attempt saw during its validated read.
  write : Option Bool -- A present tuple to install, or no write.

-- Only an attempt that sees an absent relationship prepares a write.
def add (present : Bool) : Attempt :=
  if present then ⟨true, none⟩ else ⟨false, some true⟩ -- An existing relationship gives a write-free reply.

-- Commit accepts the attempt if the relationship still matches the read.
def commit (present : Bool) (attempt : Attempt) : Option Bool :=
  if present == attempt.existedAlready then -- Validate the tuple against what the attempt read.
    some (attempt.write.getD present) -- Install the proposed tuple or keep storage as it was.
  else none -- A stale attempt fails validation and changes nothing.

-- An add prepares a write exactly when it reads the relationship as absent.
theorem add_writes_iff_absent (present : Bool) :
    (add present).write.isSome = true ↔ present = false := by
  cases present <;> decide -- Check the existing and absent cases.

-- Only the winner installs the tuple and the retry reports it existed.
theorem retry_reports_existing :
    let first := add false -- Both original attempts saw the tuple missing.
    let stale := add false -- The second attempt starts from the same observation.
    let retry := add true -- A fresh read sees the winning write.
    first.existedAlready = false ∧ -- The winner reports a new relationship.
    first.write = some true ∧ -- The winner proposes the tuple.
    commit false first = some true ∧ -- Its commit installs the tuple.
    commit true stale = none ∧ -- The stale attempt conflicts.
    retry.existedAlready = true ∧ -- The retry reads the installed tuple.
    retry.write = none ∧ -- The retry prepares no write.
    commit true retry = some true := by -- Storage still holds the winning tuple.
  decide -- Evaluate both reads, the rejected commit, and the fresh attempt.

end RelationshipAddRetry
