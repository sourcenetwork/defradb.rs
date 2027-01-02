-------------------------- MODULE BlockHandoff --------------------------
\* crates/database/pinc/src/requests.rs BlockHandoff and Node::block_sync
\* crates/database/pinc/src/endpoint.rs BlockSync::abort and Node::handle
EXTENDS Naturals
\* Early answers on the first release. Late forgets to reject before abort.
CONSTANT Mode
\* Two providers exercise both the first release and the last one.
VARIABLES pending, reply, stopped
vars == <<pending, reply, stopped>>
\* The caller is waiting for setup on both streams.
Init == pending = {1,2} /\ reply = "waiting" /\ stopped = FALSE
\* A setup finishes, fails, or is dropped when another provider wins.
Release(p) ==
    /\ p \in pending
    /\ pending' = pending \ {p}
    /\ reply' = IF reply = "waiting" /\ (pending' = {} \/ Mode = "Early")
                 THEN "ready" ELSE reply
    /\ UNCHANGED stopped
\* A refused spawn or endpoint shutdown answers before dropping the tasks.
Stop ==
    /\ ~stopped /\ reply = "waiting"
    /\ stopped' = TRUE
    /\ reply' = IF Mode = "Late" THEN reply ELSE "rejected"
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
