---- MODULE DagFetchWatchdog ----
\* The provider needs ten seconds to accept a request, then replies in 29.
\* Both the first rooted request and each selective poll must wait for that
\* reply. A productive attempt with a prior deadline cannot restart its clock.
\* Rust: crates/database/p2p/src/sync/coordinator/dag_fetcher.rs
\* poll_fetch_rooted_provider, poll_fetch_blocks and FetchWindow::deadline.
EXTENDS Naturals
CONSTANT Mode                       \* Timing policy for this run.
VARIABLES phase, clock, endAt, productive  \* One request with or without a previous block.
Init == /\ phase = "prepare"          \* The request is being built.
        /\ clock = 0 /\ endAt = 0     \* There is no active response timer.
        /\ productive \in BOOLEAN     \* Only a productive attempt has a quantum.
HandOff == /\ phase = "prepare"      \* Deliver the request to the transport.
           /\ clock' = clock + 10    \* Simulate slow preparation and dispatch.
           /\ LET origin == IF Mode = "early" THEN clock ELSE clock'  \* The old code used the earlier clock.
                  limit == IF Mode = "renew" THEN clock' + 30 ELSE 30  \* The quantum began before dispatch.
                  response == origin + 35  \* Thirty seconds plus scheduling grace.
              IN endAt' = IF productive /\ limit < response THEN limit ELSE response
           /\ phase' = "wait"        \* The provider may now answer.
           /\ UNCHANGED productive   \* Dispatch alone delivers no blocks.
Finish == /\ phase = "wait"          \* The provider sends one block 29 seconds later.
          /\ phase' = IF clock + 29 <= endAt THEN "received" ELSE "expired"
          /\ UNCHANGED <<clock, endAt, productive>>  \* Only the outcome matters now.
Next == HandOff \/ Finish            \* Prepare once and observe the result.
\* An in-time first answer must not be lost to request preparation.
INV_FirstAnswer == ~productive => phase # "expired"
\* A productive attempt cannot extend its original quantum by dispatching again.
INV_Quantum == productive => phase # "received"
====
