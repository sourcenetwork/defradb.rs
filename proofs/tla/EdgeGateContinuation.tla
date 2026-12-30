---- MODULE EdgeGateContinuation ----
\* The edge gate admits a request, two newcomers and their connection drivers.
\* A caller can pause before trying to acquire a permit, even after close.
\* The gate must never count that caller as real work, admit a driver from idle,
\* refuse a live request's driver, or reopen after drain. New requests must not
\* sneak past close, and a retry storm must not hold the drain open forever.
\* Rust: crates/foundation/edge/src/gate.rs Gate::acquire, Gate::close, Gate::drained
\* Rust: crates/foundation/edge/src/handle.rs Edge::spawn_continuation, drain_gate
\* Rust: crates/building-blocks/net/src/rt.rs ClientExecutor::execute
EXTENDS Naturals, FiniteSets                                    \* Count real permits independently of the observed word.
CONSTANTS Seal, Cas, Continue, Refuse, Deadline, Visibility       \* One red control per broken rule.
VARIABLES closed, drain, req, rc, sc, fresh, idleAdmit, liveRefused \* Request, its driver, a stray driver and two newcomers.
vars == <<closed,drain,req,rc,sc,fresh,idleAdmit,liveRefused>>    \* Record observations at the admission point.
Newcomers == {1,2}                                                \* Two callers can overlap retries forever.
One(s) == IF s = "held" THEN 1 ELSE 0                            \* Only an accepted task owns a permit.
Held == One(req) + One(rc) + One(sc)                              \* Count the request and both drivers.
        + Cardinality({n \in Newcomers : fresh[n] = "held"})      \* Include admitted newcomers, never pending ones.
Passing == Cardinality({n \in Newcomers : fresh[n] = "trying"})   \* These callers have no permit yet.
Seen == Held + IF Visibility = "both" THEN Passing ELSE 0         \* A broken split update exposes a false permit.
Draining == Held + IF Visibility = "neither" THEN 0 ELSE Passing  \* The older retry storm also leaks into the drain count.
Init == /\ closed = FALSE /\ drain = "wait" /\ req = "out"      \* No activity before startup.
        /\ rc = "none" /\ sc = "none"                             \* Neither connection driver has asked yet.
        /\ fresh = [n \in Newcomers |-> "none"]                  \* Both callers may submit.
        /\ idleAdmit = FALSE /\ liveRefused = FALSE               \* No safety violation has occurred.
Request == /\ req = "out"                                        \* An ordinary request reaches the atomic update.
           /\ req' = IF closed THEN "gone" ELSE "held"             \* Never expose a tentative increment.
           /\ UNCHANGED <<closed,drain,rc,sc,fresh,idleAdmit,liveRefused>> \* No other request runs in this step.
Ask(c, own) == /\ c = "none" /\ (~own \/ req = "held")           \* A stray or a driver's real owner asks for service.
               /\ LET yes == ~closed \/ (Continue /\ (~Cas \/ Seen > 0)) \* Check closure and count together.
                  IN /\ c' = IF yes THEN "held" ELSE "refused"      \* A single decision adds a real permit or nothing.
                     /\ idleAdmit' = (idleAdmit \/ (yes /\ closed /\ Held = 0)) \* Check actual work, not the value read.
                     /\ liveRefused' = (liveRefused \/ (~yes /\ own)) \* Track refusal of an admitted request's driver.
               /\ UNCHANGED <<closed,drain,req,fresh>>              \* Asking does not release the owner.
End(c) == /\ c = "held" /\ c' = "gone"                             \* An admitted task returns exactly one permit.
          /\ UNCHANGED <<closed,drain,fresh,idleAdmit,liveRefused>>  \* Dropping work cannot reopen the gate.
ReqEnd == End(req) /\ UNCHANGED <<rc,sc>>                          \* The request finishes.
RcEnd == End(rc) /\ UNCHANGED <<req,sc>>                           \* The owned driver finishes.
ScEnd == End(sc) /\ UNCHANGED <<req,rc>>                           \* The stray driver finishes.
FreshTry(n) == /\ fresh[n] \in {"none","refused"}                  \* A new or previously refused caller arrives.
               /\ fresh' = [fresh EXCEPT ![n] = "trying"]          \* It can pause before the atomic update.
               /\ UNCHANGED <<closed,drain,req,rc,sc,idleAdmit,liveRefused>> \* A pause never creates a held permit.
FreshDecide(n) == /\ fresh[n] = "trying"                           \* The caller now checks the packed gate state.
                  /\ fresh' = [fresh EXCEPT ![n] = IF Refuse /\ closed THEN "refused" ELSE "held"] \* Refuse after close.
                  /\ UNCHANGED <<closed,drain,req,rc,sc,idleAdmit,liveRefused>> \* Other callers keep their state.
FreshEnd(n) == /\ fresh[n] = "held"                               \* Ordinary work returns its permit.
               /\ fresh' = [fresh EXCEPT ![n] = "none"]            \* The same caller may return with new work.
               /\ UNCHANGED <<closed,drain,req,rc,sc,idleAdmit,liveRefused>> \* The gate stays closed if it was closed.
Close == /\ ~closed /\ drain = "wait" /\ closed' = TRUE             \* Set the low bit without touching the permit count.
         /\ UNCHANGED <<drain,req,rc,sc,fresh,idleAdmit,liveRefused>> \* Existing permits remain valid.
Finish == /\ closed /\ drain = "wait" /\ Draining = 0               \* The drain has no work left to await.
          /\ drain' = "done" /\ closed' = Seal                       \* The closed idle word must be permanent.
          /\ UNCHANGED <<req,rc,sc,fresh,idleAdmit,liveRefused>>      \* Returning cannot grant new work.
Expire == /\ Deadline /\ closed /\ drain = "wait" /\ drain' = "expired" \* A deadline may end the wait earlier.
          /\ UNCHANGED <<closed,req,rc,sc,fresh,idleAdmit,liveRefused>> \* A timeout does not finish a job.
Next == \/ Request \/ ReqEnd \/ RcEnd \/ ScEnd                         \* Ordinary admission or task release.
        \/ (Ask(rc,TRUE) /\ UNCHANGED sc)                           \* A request starts its own driver.
        \/ (Ask(sc,FALSE) /\ UNCHANGED rc)                          \* A pooled client may try a stray driver.
        \/ (\E n \in Newcomers : FreshTry(n) \/ FreshDecide(n) \/ FreshEnd(n)) \* A caller can keep retrying.
        \/ Close \/ Finish \/ Expire                                  \* Shutdown competes with every step.
Fairness == /\ WF_vars(Close) /\ WF_vars(Finish) /\ WF_vars(Expire)  \* Close and drain eventually get a turn.
            /\ WF_vars(ReqEnd) /\ WF_vars(RcEnd) /\ WF_vars(ScEnd)  \* Every held task eventually finishes.
            /\ \A n \in Newcomers : WF_vars(FreshDecide(n)) /\ WF_vars(FreshEnd(n)) \* No paused caller stays paused forever.
Spec == Init /\ [][Next]_vars /\ Fairness                            \* Permit arbitrary scheduling of fair actions.
\* All local phases and observations must stay in their declared domains.
TypeOK == /\ Held \in 0..5 /\ closed \in BOOLEAN                     \* At most five pieces of work exist.
          /\ drain \in {"wait","done","expired"} /\ req \in {"out","held","gone"} \* Request and drain states.
          /\ {rc,sc} \subseteq {"none","held","gone","refused"}       \* Driver states are terminal after refusal.
          /\ fresh \in [Newcomers -> {"none","trying","held","refused"}] \* Newcomers can retry.
          /\ idleAdmit \in BOOLEAN /\ liveRefused \in BOOLEAN        \* Both recorded violations are flags.
\* Nothing may be held after a successful drain.
INV_NothingAfterDrain == drain = "done" => Held = 0                   \* A deadline is not a successful drain.
\* A request still holding a permit must be able to continue.
INV_InFlightContinues == ~liveRefused                                 \* A plain spawn cannot replace its driver.
\* No idle closed gate may admit a continuation, even during a rejected spawn.
INV_NoContinuationWhenIdle == ~idleAdmit                              \* Compare with ownership, not passing attempts.
SomeRetry == \E n \in Newcomers : fresh[n] = "refused" /\ FreshTry(n) \* A caller tries again after refusal.
\* A drain without a deadline must finish after refusals stop retrying.
LIVE_DrainEndsOnceRetriesStop == (<>[][~SomeRetry]_vars) => <>(drain = "done") \* A stream of accepted work must not keep it live.
\* The fixed gate also drains through a retry storm; a deadline may cut it short.
LIVE_DrainReturns == closed ~> (drain \in {"done","expired"})        \* Refused retries are invisible to the drain.
====
