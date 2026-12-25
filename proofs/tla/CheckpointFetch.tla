---- MODULE CheckpointFetch ----
\* block/compaction/snapshot.rs recover_staged_lww fetches a head. A refused or failed
\* restore must leave the blockstore as it was, even after a successful fetch.
CONSTANT EarlyWrite \* The broken helper commits bytes before authorization.
CONSTANT SkipAccess \* The broken receiver requests heads without a read check.
VARIABLE allowed \* Whether the replica can read when it asks for heads.
CONSTANT DropConflict \* The broken installer discards the indexer's notification.
VARIABLES conflict, published \* A detected conflict and its committed event.
VARIABLES phase, present, stored \* Track the step, initial bytes and persistent bytes.
Init == /\ phase = "start" \* Recovery starts without a decision.
        /\ allowed \in BOOLEAN \* A live grant may be absent.
        /\ conflict \in BOOLEAN \* The indexer may find a duplicate key.
        /\ published = FALSE \* No event is visible before commit.
        /\ present \in BOOLEAN \* Another operation may already have stored this head.
        /\ stored = present \* No change has happened yet.
Fetch == /\ phase = "start" \* Only fetch once.
         /\ allowed \/ SkipAccess \* staged_lww_restore_heads checks before either fetcher runs.
         /\ UNCHANGED allowed \* Remember the decision at request time.
         /\ UNCHANGED <<conflict, published>> \* Fetching does not notify observers.
         /\ phase' = "fetched" \* The head is in memory.
         /\ stored' = (present \/ EarlyWrite) \* Only the bug publishes bytes now.
         /\ UNCHANGED present \* Keep the initial state for comparison.
Finish == /\ phase = "fetched" \* Decide after fetching.
          /\ UNCHANGED allowed \* A later revocation can still cause denial.
          /\ UNCHANGED conflict \* Keep the indexer's result.
          /\ phase' \in {"denied", "aborted", "installed"} \* Authorization or installation may fail.
          /\ published' = (conflict /\ ~DropConflict /\ phase' = "installed") \* Only a committed install emits its event.
          /\ stored' = (stored \/ phase' = "installed") \* A commit publishes the head.
          /\ UNCHANGED present \* Keep the original state.
Next == Fetch \/ Finish \/ UNCHANGED <<phase, present, stored, conflict, published, allowed>> \* Finished attempts can rest.
\* An initially denied reader never requests blocks.
AuthorizedFetch == phase = "start" \/ allowed
\* Every committed conflict is reported and no other attempt reports one.
ConflictDelivered == published = (conflict /\ phase = "installed")
\* Only a successful install may add a missing head.
AtomicInstall == stored = (present \/ phase = "installed")
====
