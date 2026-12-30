--------------------------- MODULE ServiceDisposal ---------------------------
\* A host stops a service while its worker is inside a poll. Shutdown can stop
\* the clock first. The host must never return while the poll still owns resources,
\* forget to cancel or join the service, or wait on work that was refused.
\* Rust: crates/foundation/edge/src/task.rs Service::stopped, Running::abort
EXTENDS Naturals                                                       \* Count releases observed by the caller.
CONSTANT Fault                                                          \* Each red control breaks one part of disposal.
VARIABLES phase, submitted, clockStopped, abort, drops, ready             \* The host watches an admitted or refused service.
vars == <<phase,submitted,clockStopped,abort,drops,ready>>                 \* Keep each observation through the stop call.
Init == /\ phase = "stop" /\ submitted \in BOOLEAN /\ clockStopped \in BOOLEAN \* Clock shutdown can precede cancellation.
        /\ abort = FALSE /\ drops = 0 /\ ready = FALSE                    \* No work has been joined yet.
Stop == /\ phase = "stop" /\ phase' = "held"                            \* The host stops the service during a poll.
        /\ abort' = (submitted /\ Fault # "abort")                      \* Request cancellation of the running service.
        /\ ready' = IF submitted THEN clockStopped /\ Fault = "timer" ELSE Fault # "refusal" \* Wait for real disposal, not timer closure.
        /\ UNCHANGED <<submitted,clockStopped,drops>>                    \* A held poll has not returned.
Return == /\ phase = "held" /\ phase' = "join"                         \* The worker leaves the held poll.
          /\ drops' = IF abort THEN 1 ELSE 0                              \* The cancelled service releases its resources once.
          /\ UNCHANGED <<submitted,clockStopped,abort,ready>>            \* A refused service owns nothing.
Join == /\ phase = "join" /\ phase' = "done"                           \* The host polls the join once more.
        /\ ready' = (~submitted \/ (drops = 1 /\ Fault # "lost"))       \* A joined service finishes even with its clock stopped.
        /\ UNCHANGED <<submitted,clockStopped,abort,drops>>              \* Joining never drops the same value twice.
Next == Stop \/ Return \/ Join                                            \* Worker and host take turns around the held poll.
\* No early return, abandoned work or blocking a refused caller.
INV_Disposed == /\ (phase = "held" => ready = ~submitted)               \* A clock signal is not a release.
                /\ (phase = "done" => ready /\ drops = (IF submitted THEN 1 ELSE 0)) \* Successful stop observes disposal exactly once.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
