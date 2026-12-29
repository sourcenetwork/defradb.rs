------------------------- MODULE DrivenRest -------------------------
\* Rust: crates/foundation/workers/src/pool/driven.rs turn
\* Rust: crates/foundation/workers/src/worker/run.rs rest
\* Rust: crates/foundation/workers/src/worker/signal.rs notify
\* A caller stops on zero. A job arrives before the final check or after
\* parking. The first needs a retry; the second must ring the caller's bell.
\* An idle pool stays quiet and a finished worker does not spin.
EXTENDS Naturals                                             \* actual progress and wake counts
CONSTANT Mode                                                 \* omit one wake or stopping rule
VARIABLES phase, event, queued, parked, wakes, ran, rounds      \* parked records whether the final check armed a wake
vars == <<phase,event,queued,parked,wakes,ran,rounds>>          \* all state of one turn
Init == /\ phase="empty" /\ event \in {"gap","late","idle","stop","busy"} \* distinct schedules
        /\ queued=FALSE /\ parked=FALSE /\ wakes=0            \* no spare wake token
        /\ ran=0 /\ rounds=1                                 \* driver has looked at its queue
Arrive == /\ phase="empty" /\ phase'="check"                  \* after the last inbox pop
          /\ queued'=(event="gap")                           \* this push sees a running worker
          /\ ran'=(IF event="busy" THEN 1 ELSE 0)             \* a busy round has real progress
          /\ UNCHANGED <<event,parked,wakes,rounds>>          \* no wake while running
Check == /\ phase="check" /\ phase'="return"                  \* attempt to park only when empty
         /\ parked'=(ran=0 /\ ~queued /\ event#"stop" /\ Mode#"Unarmed") \* park before later pushes
         /\ rounds'=(IF (queued /\ Mode#"Lost") \/ (Mode="Spin" /\ event="stop") \/ (Mode="Drain" /\ ran>0) THEN 2 ELSE 1) \* retry rejected rest only
         /\ UNCHANGED <<event,queued,wakes,ran>>              \* no invented progress
Finish == /\ phase="return" /\ phase'="done"                  \* caller observes the round's result
          /\ ran'=(IF queued /\ rounds=2 THEN 1 ELSE ran)     \* a retry consumes the job
          /\ queued'=(event="late" \/ (queued /\ rounds=1))  \* later job waits for its wake
          /\ wakes'=(IF parked /\ event="late" THEN (IF Mode="Double" THEN 2 ELSE 1) ELSE 0) \* a parked push rings once
          /\ UNCHANGED <<event,parked,rounds>>                \* no extra driver call
Next == Arrive \/ Check \/ Finish                              \* ordered through the idle boundary
\* No job is stranded, and neither idle nor shutdown forces the caller to spin.
INV_Wake == phase="done" =>                                   \* check each schedule independently
  /\ ran=(IF event \in {"busy","gap"} THEN 1 ELSE 0)           \* report actual work only
  /\ queued=(event="late") /\ wakes=(IF queued THEN 1 ELSE 0) \* exactly one wake for parked work
  /\ rounds=(IF event="gap" THEN 2 ELSE 1)                    \* no extra turn on shutdown or progress
  /\ parked=(event \in {"late","idle"})                       \* idle means safe to await a push
Spec == Init /\ [][Next]_vars                                \* follow the submission through the caller's return
================================================================================
