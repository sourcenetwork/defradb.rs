---- MODULE BroadcastFailureGate ----
\* The story, in plain words.
\*
\* Multiple background gossip tasks on one node can fail at the same time.
\* To avoid flooding logs while still reporting every failure, each
\* SyncCoordinator owns two atomic rate-limit gates: one for expected
\* transport/backpressure failures (logged at WARN) and one for unexpected
\* errors such as signing or codec failures (logged at ERROR).
\*
\* Each caller samples the monotonic clock, reads the gate's
\* (nextEmit, suppressed) pair, and updates it with compare-and-swap (CAS):
\*   - if now >= nextEmit, the caller wins the window, emits one summary
\*     reporting the prior window's suppressed count, sets nextEmit = now +
\*     Window, and resets suppressed to 0;
\*   - if now < nextEmit, the caller suppresses its log and increments
\*     suppressed by 1.
\*
\* Who acts: concurrent failure callers (each carrying category "expected" or
\* "unexpected") and a monotonic clock.
\*
\* What must never happen:
\*   1. a failure is lost or double-counted across concurrent CAS updates -
\*      INV_Conservation and INV_PerCategoryConservation;
\*   2. two callers in the same category both emit inside the same window -
\*      INV_AtMostOneEmitPerWindow;
\*   3. an expected transport failure suppresses the first unexpected error -
\*      INV_CategoryIsolation.
\*
\* Rust anchors: `crates/database/p2p/src/sync/coordinator/failure_gate.rs`
\* `BroadcastFailureGate::admit`, `BroadcastFailureGates::admit`;
\* `crates/database/db/src/merge/broadcast_mutator/broadcast.rs`
\* `log_broadcast_failure`.

EXTENDS Naturals, FiniteSets

\* Window: summary interval (scaled from BROADCAST_FAILURE_SUMMARY_WINDOW).
\* MaxTime: upper bound on the model clock so TLC explores a finite graph.
\* Callers: concurrent tasks invoking admit on one coordinator.
\* UseCas: TRUE uses atomic CAS with retry; FALSE overwrites without CAS (RED).
\* SeparateCategories: TRUE gives expected and unexpected separate gates;
\*   FALSE shares one gate across both categories (RED).
CONSTANTS Window, MaxTime, Callers, UseCas, SeparateCategories

ASSUME Window \in Nat \ {0}
ASSUME MaxTime \in Nat
ASSUME UseCas \in BOOLEAN
ASSUME SeparateCategories \in BOOLEAN

\* The two independent failure categories on a coordinator.
Categories == {"expected", "unexpected"}

\* Which gate slot a category writes to.
Slot(cat) == IF SeparateCategories THEN cat ELSE "expected"

\* gate: current atomic GateState per slot.
\* now: monotonic clock shared by callers on this coordinator.
\* pc: caller program counter ("idle", "loaded", or "done").
\* callerCat: category chosen when a caller starts.
\* sampleTime: clock reading sampled before entering the CAS loop.
\* observed: GateState snapshot loaded by the caller.
\* failures, emitted, reportedSuppressed: ghost counters per category.
\* doubleEmitted: TRUE if two callers emitted inside the same window.
\* blockedUnexpected: TRUE if an unexpected failure was suppressed while
\*   zero unexpected failures had ever emitted.
VARIABLES
    gate, now, pc, callerCat, sampleTime, observed,
    failures, emitted, reportedSuppressed, doubleEmitted, blockedUnexpected

vars == <<
    gate, now, pc, callerCat, sampleTime, observed,
    failures, emitted, reportedSuppressed, doubleEmitted, blockedUnexpected
>>

\* Every variable holds a value of its kind.
TypeOK ==
    /\ gate \in [Categories -> [nextEmit: 0..(MaxTime + Window), suppressed: 0..Cardinality(Callers)]]
    /\ now \in 0..MaxTime
    /\ pc \in [Callers -> {"idle", "loaded", "done"}]
    /\ callerCat \in [Callers -> Categories]
    /\ sampleTime \in [Callers -> 0..MaxTime]
    /\ observed \in [Callers -> [nextEmit: 0..(MaxTime + Window), suppressed: 0..Cardinality(Callers)]]
    /\ failures \in [Categories -> 0..Cardinality(Callers)]
    /\ emitted \in [Categories -> 0..Cardinality(Callers)]
    /\ reportedSuppressed \in [Categories -> 0..Cardinality(Callers)]
    /\ doubleEmitted \in BOOLEAN
    /\ blockedUnexpected \in BOOLEAN

\* Initial state: both gates start ready to emit at t = 0 with 0 suppressed.
Init ==
    /\ gate = [k \in Categories |-> [nextEmit |-> 0, suppressed |-> 0]]
    /\ now = 0
    /\ pc = [c \in Callers |-> "idle"]
    /\ callerCat = [c \in Callers |-> "expected"]
    /\ sampleTime = [c \in Callers |-> 0]
    /\ observed = [c \in Callers |-> [nextEmit |-> 0, suppressed |-> 0]]
    /\ failures = [k \in Categories |-> 0]
    /\ emitted = [k \in Categories |-> 0]
    /\ reportedSuppressed = [k \in Categories |-> 0]
    /\ doubleEmitted = FALSE
    /\ blockedUnexpected = FALSE

\* A caller samples the clock and loads the current gate state.
Start(c, cat) ==
    /\ pc[c] = "idle"
    /\ pc' = [pc EXCEPT ![c] = "loaded"]
    /\ callerCat' = [callerCat EXCEPT ![c] = cat]
    /\ sampleTime' = [sampleTime EXCEPT ![c] = now]
    /\ observed' = [observed EXCEPT ![c] = gate[Slot(cat)]]
    /\ UNCHANGED <<gate, now, failures, emitted, reportedSuppressed, doubleEmitted, blockedUnexpected>>

\* Under CAS, a caller whose snapshot is stale reloads the current gate state.
Retry(c) ==
    /\ pc[c] = "loaded"
    /\ UseCas
    /\ gate[Slot(callerCat[c])] # observed[c]
    /\ observed' = [observed EXCEPT ![c] = gate[Slot(callerCat[c])]]
    /\ UNCHANGED <<gate, now, pc, callerCat, sampleTime, failures, emitted, reportedSuppressed, doubleEmitted, blockedUnexpected>>

\* A caller commits its update (atomically under CAS, or blindly when ~UseCas).
Commit(c) ==
    /\ pc[c] = "loaded"
    /\ (~UseCas \/ gate[Slot(callerCat[c])] = observed[c])
    /\ LET k == callerCat[c]
           s == Slot(k)
           obs == observed[c]
           t == sampleTime[c]
       IN IF t >= obs.nextEmit
          THEN \* Window is due: emit one summary carrying obs.suppressed.
               /\ gate' = [gate EXCEPT ![s] = [nextEmit |-> t + Window, suppressed |-> 0]]
               /\ failures' = [failures EXCEPT ![k] = @ + 1]
               /\ emitted' = [emitted EXCEPT ![k] = @ + 1]
               /\ reportedSuppressed' = [reportedSuppressed EXCEPT ![k] = @ + obs.suppressed]
               /\ doubleEmitted' = (doubleEmitted \/ t < gate[s].nextEmit)
               /\ UNCHANGED blockedUnexpected
          ELSE \* Inside an active window: suppress and increment the counter.
               /\ gate' = [gate EXCEPT ![s] = [nextEmit |-> obs.nextEmit, suppressed |-> obs.suppressed + 1]]
               /\ failures' = [failures EXCEPT ![k] = @ + 1]
               /\ blockedUnexpected' = (blockedUnexpected \/ (k = "unexpected" /\ emitted["unexpected"] = 0))
               /\ UNCHANGED <<emitted, reportedSuppressed, doubleEmitted>>
    /\ pc' = [pc EXCEPT ![c] = "done"]
    /\ UNCHANGED <<now, callerCat, sampleTime, observed>>

\* Monotonic clock ticks forward up to MaxTime.
Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<gate, pc, callerCat, sampleTime, observed, failures, emitted, reportedSuppressed, doubleEmitted, blockedUnexpected>>

\* Terminal stutter once every caller finished and the bounded clock reached MaxTime.
Done ==
    /\ \A c \in Callers : pc[c] = "done"
    /\ now = MaxTime
    /\ UNCHANGED vars

Next ==
    \/ (\E c \in Callers, cat \in Categories : Start(c, cat))
    \/ (\E c \in Callers : Retry(c) \/ Commit(c))
    \/ Tick
    \/ Done

Spec == Init /\ [][Next]_vars

\* Promise: every completed failure is accounted for exactly once (either
\* emitted itself, reported in a later summary, or held in the pending count).
INV_Conservation ==
    failures["expected"] + failures["unexpected"]
      = emitted["expected"] + emitted["unexpected"]
      + reportedSuppressed["expected"] + reportedSuppressed["unexpected"]
      + gate["expected"].suppressed + gate["unexpected"].suppressed

\* Promise: when categories have separate gates, conservation holds per
\* category independently without cross-category leakage.
INV_PerCategoryConservation ==
    SeparateCategories =>
      \A k \in Categories :
        failures[k] = emitted[k] + reportedSuppressed[k] + gate[k].suppressed

\* Promise: at most one summary emits per category within an active window.
INV_AtMostOneEmitPerWindow == ~doubleEmitted

\* Promise: an expected transport failure never suppresses the first
\* unexpected failure.
INV_CategoryIsolation == ~blockedUnexpected
====
