---- MODULE IdleHomeRefresh ----
\* A healthy local home becomes quiet. Its verified state ages out.
\* A read must enter the verified boundary and refresh evidence, not mine a block.
\* Rust: crates/engine/vera-embedded/src/host.rs placed;
\* crates/engine/vera/src/vera_rs/provider.rs query_policy_current;
\* crates/engine/vera/src/vera_rs/provider/verified.rs WallPace::fresh.
\* Related current reads: crates/engine/vera/src/vera_rs/provider.rs rotate_hybrid_worker;
\* crates/engine/vera/src/vera_rs/follow/chain.rs require_replay_signing_key;
\* crates/engine/vera/src/vera_rs/provider/sealed_bulletin.rs refreshed_sealed_bulletin_state, sealed_bulletin_records.
EXTENDS Naturals
\* Each RED configuration removes exactly one necessary guard.
CONSTANTS DemandDriven, InsideVerified, LocalRefresh, CheckFresh
\* The read's phase, state freshness, finalized height, and whether it answered stale.
VARIABLES pc, fresh, height, staleAnswer, idled
\* Every variable for stuttering steps.
vars == <<pc, fresh, height, staleAnswer, idled>>
\* A fresh head exists before the home goes quiet.
Init == /\ pc = "idle" /\ fresh = TRUE /\ height = 1
        /\ staleAnswer = FALSE /\ idled = FALSE
\* Quietness expires evidence; demand-driven operation produces no empty block.
Idle == /\ pc = "idle" /\ ~idled
        /\ fresh' = FALSE /\ idled' = TRUE
        /\ height' = IF DemandDriven THEN height ELSE height + 1
        /\ UNCHANGED <<pc, staleAnswer>>
\* A stale check inside verified waits; outside it incorrectly ends the read.
Ask == /\ pc = "idle" /\ idled
       /\ pc' = IF fresh \/ ~CheckFresh THEN "done"
                 ELSE IF InsideVerified THEN "waiting" ELSE "failed"
       /\ staleAnswer' = (~fresh /\ ~CheckFresh)
       /\ UNCHANGED <<fresh, height, idled>>
\* Local refresh authenticates the same finalized head, without changing its height.
Refresh == /\ pc = "waiting"
           /\ fresh' = LocalRefresh
           /\ pc' = IF LocalRefresh THEN "idle" ELSE "failed"
           /\ UNCHANGED <<height, staleAnswer, idled>>
\* These are the complete small protocol's steps.
Next == Idle \/ Ask \/ Refresh
\* All executions, including pauses.
Spec == Init /\ [][Next]_vars
\* A healthy local read never terminates merely because its state was idle.
INV_HealthyRead == pc # "failed"
\* Expired evidence never answers an access question.
INV_NoStaleAnswer == ~staleAnswer
\* Neither idle operation nor evidence refresh creates an empty block.
INV_NoEmptyBlock == height = 1
====
