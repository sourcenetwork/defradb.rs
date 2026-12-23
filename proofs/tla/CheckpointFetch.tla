---- MODULE CheckpointFetch ----
\* snapshot.rs recover_staged_lww fetches a head. A refused or failed
\* restore must leave the blockstore as it was, even after a successful fetch.
CONSTANT EarlyWrite \* The broken helper commits bytes before authorization.
VARIABLES phase, present, stored \* Track the step, initial bytes and persistent bytes.
Init == /\ phase = "start" \* Recovery starts without a decision.
        /\ present \in BOOLEAN \* Another operation may already have stored this head.
        /\ stored = present \* No change has happened yet.
Fetch == /\ phase = "start" \* Only fetch once.
         /\ phase' = "fetched" \* The head is in memory.
         /\ stored' = (present \/ EarlyWrite) \* Only the bug publishes bytes now.
         /\ UNCHANGED present \* Keep the initial state for comparison.
Finish == /\ phase = "fetched" \* Decide after fetching.
          /\ phase' \in {"denied", "aborted", "installed"} \* Authorization or installation may fail.
          /\ stored' = (stored \/ phase' = "installed") \* A commit publishes the head.
          /\ UNCHANGED present \* Keep the original state.
Next == Fetch \/ Finish \/ UNCHANGED <<phase, present, stored>> \* Finished attempts can rest.
\* Only a successful install may add a missing head.
AtomicInstall == stored = (present \/ phase = "installed")
====
