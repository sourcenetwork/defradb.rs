-------------------------- MODULE BlockHandoff --------------------------
\* A caller asks two providers for blocks. The read clock starts only after
\* both setups finish. If the endpoint stops first, the caller must receive
\* an error even when cancelled tasks later release their setup handles.
\* crates/database/pinc/src/requests.rs BlockHandoff and Node::block_sync
\* crates/database/pinc/src/endpoint.rs BlockSync::abort and Node::handle
\* Use natural numbers to identify the two providers.
EXTENDS Naturals
\* Early answers on the first release. Late forgets to reject before abort.
CONSTANT Mode
\* Two providers exercise both the first release and the last one.
VARIABLES pending, reply, stopped
\* Collect all three values so a step can leave them unchanged.
vars == <<pending, reply, stopped>>
\* The caller is waiting for setup on both streams.
Init == pending = {1,2} /\ reply = "waiting" /\ stopped = FALSE
\* A setup finishes, fails, or is dropped when another provider wins.
Release(p) ==
\* Only a provider still opening its stream may finish.
    /\ p \in pending
\* Remove just that provider from the pending set.
    /\ pending' = pending \ {p}
\* Normally the last provider alone can answer a waiting caller.
    /\ reply' = IF reply = "waiting" /\ (pending' = {} \/ Mode = "Early")
\* Keep any previous answer, including a rejection.
                 THEN "ready" ELSE reply
\* A provider cannot stop or restart the endpoint.
    /\ UNCHANGED stopped
\* A refused spawn or endpoint shutdown answers before dropping the tasks.
Stop ==
\* Only a pending setup can be interrupted.
    /\ ~stopped /\ reply = "waiting"
\* Record the interruption before cancelled providers release.
    /\ stopped' = TRUE
\* The late variant leaves the caller waiting for a false success.
    /\ reply' = IF Mode = "Late" THEN reply ELSE "rejected"
\* The providers release their own handles later.
    /\ UNCHANGED pending
\* Tasks can release in either order, including after rejection.
Next == (\E p \in pending : Release(p)) \/ Stop
\* Assume each provider eventually finishes setup or is cancelled.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
\* Promise: no read budget starts while any stream is still opening.
INV_NoEarlyReply == reply = "ready" => pending = {}
\* Promise: shutdown during setup rejects the caller, even on the last drop.
INV_StoppedRejects == stopped => reply = "rejected"
\* Promise: under the setup deadline the caller eventually hears back.
LIVE_Answered == <>(reply # "waiting")
========================================================================
