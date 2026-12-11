---- MODULE ProximityLinkPause ----
\* The story, in plain words.
\*
\* A phone's radio (the host) hands a DefraDB node the bytes its local links
\* receive. The node's endpoint takes them, one piece at a time, from a queue
\* with a budget. When the budget is spent, the node refuses the next piece:
\* the host keeps it and stops reading that link (the link is paused) until
\* the node says, in LinkHost::resume, that it has room again.
\*
\* Two actors run at once. The host thread, for each link, checks the
\* budget, then (if there is no room) puts the link on the paused list and
\* wakes the endpoint. The endpoint thread takes pieces, and after each thing
\* it handles it sweeps the paused list: once the bytes waiting are down to
\* half the budget, it resumes every paused link.
\*
\* What can go wrong: the host checks, finds no room, and before it puts the
\* link on the paused list the endpoint takes every piece and sweeps an empty
\* list. Then the host pauses the link, and the endpoint, with nothing in its
\* queues, waits for ever. The wake closes that gap: after pausing, the host
\* sends the endpoint one wake, unless a wake it has not looked at yet is
\* already on its way (the flag wake_pending).
\*
\* What must never happen: a link stays paused for ever while its host still
\* has bytes for it (LIVE_AllDelivered); a link is resumed while the node is
\* still more than half full, only to be refused again (INV_ResumeWithRoom);
\* more than one wake waits in its queue (INV_OneWake).
\*
\* Rust code modelled (crates/database/pinc/src/local_link/):
\*   | Action      | Code                                                      |
\*   |-------------|-----------------------------------------------------------|
\*   | HostCheck   | local_link/host.rs LocalLinks::received: the budget check            |
\*   | HostTake    | local_link/host.rs LocalLinks::received: the bytes are queued        |
\*   | HostPause   | local_link/host.rs LocalLinks::received: paused.push                 |
\*   | HostWake    | local_link/host.rs LocalLinks::wake: the flag and wakes.try_send     |
\*   | EndTake     | local_link/bridge.rs Node::run_links: an inbound piece, Shared::taken|
\*   | EndWake     | local_link/bridge.rs Node::run_links: a wake, Shared::woken's swap   |
\*   | EndSweep    | local_link/bridge.rs Node::run_links then local_link/host.rs Shared::unpause,   |
\*   |             | RESUME_AT, and LinkHost::resume                           |
\* Requests to release (Shared::released: a link the node refused in
\* LocalLinks::opened, or LocalLinks::open_failed) and device reports
\* (Shared::sighted, ProximityLinkReports.tla) ride the same wake; each is
\* one more host-side push before HostWake.
\*
\* Guards, each turned off by one RED configuration:
\*   | WakeGuard   | the host wakes the endpoint after pausing a link          |
\*   | ClearFirst  | the endpoint clears the flag before it sweeps, not after  |
\*   | ClearRmw    | the clear is a swap, not a plain store: a plain store may |
\*   |             | land only after the sweep's reads of the queues, as a     |
\*   |             | store buffer lets it, though the code clears first        |
\*   | GateGuard   | the sweep resumes links only once at most RESUME_AT waits |
EXTENDS Naturals, FiniteSets

CONSTANTS Links, Pieces, Budget, ResumeAt, WakeGuard, ClearFirst, ClearRmw, GateGuard
\* Links: the links; Pieces: what each link's host still has to deliver;
\* Budget: the pieces the node holds untaken at most (INBOUND_BUDGET);
\* ResumeAt: at most this many waiting before paused links resume.

ASSUME /\ Pieces \in Nat \ {0}
       /\ Budget \in Nat \ {0}
       /\ ResumeAt \in 0..Budget
       /\ \A g \in {WakeGuard, ClearFirst, ClearRmw, GateGuard} : g \in BOOLEAN
\* The sizes are sensible and each guard is on or off.

VARIABLES
  left,        \* left[l]: pieces link l's host has not handed over yet
  hpc,         \* hpc[l]: where link l's host thread is: "read", "full", "paused"
  reading,     \* reading[l]: the host reads link l (not paused)
  held,        \* pieces handed over and not yet taken by the endpoint
  paused,      \* the paused list, Shared::paused
  pending,     \* Shared::wake_pending: a wake is out and not looked at
  wakes,       \* wakes waiting in the endpoint's wake queue
  epc,         \* where the endpoint is: "wait" for its queues, "sweep",
               \* or, RED ClearFirst only, "sweepWake" (sweeping after a wake
               \* whose flag is still set) and "clear" (clearing it last)
  resumedAt    \* the pieces waiting at the last resume, or Budget + 1 for none

vars == <<left, hpc, reading, held, paused, pending, wakes, epc, resumedAt>>
\* Every variable, for stuttering steps.

NoResume == Budget + 1
\* A value resumedAt holds until a sweep first resumes a link.

TypeOK ==
  \* Each variable stays in its range.
  /\ left \in [Links -> 0..Pieces]
  /\ hpc \in [Links -> {"read", "full", "paused"}]
  /\ reading \in [Links -> BOOLEAN]
  /\ held \in 0..Budget
  /\ paused \subseteq Links
  /\ pending \in BOOLEAN
  /\ wakes \in 0..1
  /\ epc \in {"wait", "sweep", "sweepWake", "clear"}
  /\ resumedAt \in 0..NoResume

Init ==
  \* Every link has all its pieces to deliver, nothing is held or paused,
  \* and the endpoint waits on its queues.
  /\ left = [l \in Links |-> Pieces]
  /\ hpc = [l \in Links |-> "read"]
  /\ reading = [l \in Links |-> TRUE]
  /\ held = 0
  /\ paused = {}
  /\ pending = FALSE
  /\ wakes = 0
  /\ epc = "wait"
  /\ resumedAt = NoResume

Room == held + 1 <= Budget \/ held = 0
\* received takes a piece when it fits the budget, or when nothing is held.

HostTake(l) ==
  \* The host hands link l's next piece over and the node has room: queued.
  /\ hpc[l] = "read" /\ reading[l] /\ left[l] > 0
  /\ Room
  /\ held' = held + 1
  /\ left' = [left EXCEPT ![l] = @ - 1]
  /\ UNCHANGED <<hpc, reading, paused, pending, wakes, epc, resumedAt>>

HostCheck(l) ==
  \* The host hands link l's next piece over and the node has no room: it is
  \* refused, the host keeps it and stops reading l. The link is not on the
  \* paused list yet: this is the gap the wake covers.
  /\ hpc[l] = "read" /\ reading[l] /\ left[l] > 0
  /\ ~Room
  /\ hpc' = [hpc EXCEPT ![l] = "full"]
  /\ reading' = [reading EXCEPT ![l] = FALSE]
  /\ UNCHANGED <<left, held, paused, pending, wakes, epc, resumedAt>>

HostPause(l) ==
  \* The refused link goes on the paused list.
  /\ hpc[l] = "full"
  /\ paused' = paused \cup {l}
  /\ hpc' = [hpc EXCEPT ![l] = "paused"]
  /\ UNCHANGED <<left, reading, held, pending, wakes, epc, resumedAt>>

HostWake(l) ==
  \* Then the host wakes the endpoint, unless a wake is already out (RED
  \* WakeGuard: it sends none). try_send into a queue of one: a second wake
  \* is dropped. Either way the host thread goes back to waiting for resume.
  /\ hpc[l] = "paused"
  /\ IF WakeGuard /\ ~pending
       THEN /\ pending' = TRUE
            /\ wakes' = 1
       ELSE UNCHANGED <<pending, wakes>>
  /\ hpc' = [hpc EXCEPT ![l] = "read"]
  /\ UNCHANGED <<left, reading, held, paused, epc, resumedAt>>

EndTake ==
  \* The endpoint takes a piece from its inbound queue, then sweeps.
  /\ epc = "wait" /\ held > 0
  /\ held' = held - 1
  /\ epc' = "sweep"
  /\ UNCHANGED <<left, hpc, reading, paused, pending, wakes, resumedAt>>

EndWake ==
  \* The endpoint takes the wake. With ClearFirst it clears the flag now,
  \* before it sweeps (RED: after the sweep, in EndClear). With ClearRmw the
  \* clear is a swap, which the sweep's reads cannot pass; a plain store (RED
  \* ClearRmw) may instead land only after the sweep has read the queues,
  \* exactly as if the code cleared last.
  /\ epc = "wait" /\ wakes = 1
  /\ wakes' = 0
  /\ \/ /\ ClearFirst
        \* The clear lands before the sweep looks.
        /\ pending' = FALSE
        /\ epc' = "sweep"
     \/ /\ ~(ClearFirst /\ ClearRmw)
        \* The clear lands only after the sweep: cleared last by the code,
        \* or a plain store still in the store buffer.
        /\ pending' = pending
        /\ epc' = "sweepWake"
  /\ UNCHANGED <<left, hpc, reading, held, paused, resumedAt>>

CanResume == ~GateGuard \/ held <= ResumeAt
\* Shared::unpause resumes once at most RESUME_AT pieces wait (RED GateGuard:
\* whenever it is called).

EndSweep ==
  \* The sweep after every event: with room, every paused link is resumed and
  \* its host reads again. Without ClearFirst the flag is cleared only after,
  \* in EndClear: a link paused in between finds the flag still set.
  /\ epc \in {"sweep", "sweepWake"}
  /\ IF CanResume /\ paused # {}
       THEN /\ reading' = [l \in Links |-> IF l \in paused THEN TRUE ELSE reading[l]]
            /\ paused' = {}
            /\ resumedAt' = held
       ELSE UNCHANGED <<reading, paused, resumedAt>>
  /\ epc' = IF epc = "sweepWake" THEN "clear" ELSE "wait"
  /\ UNCHANGED <<left, hpc, held, pending, wakes>>

EndClear ==
  \* RED ClearFirst or ClearRmw only: after a wake, the flag's clear lands
  \* once the sweep has looked.
  /\ epc = "clear"
  /\ pending' = FALSE
  /\ epc' = "wait"
  /\ UNCHANGED <<left, hpc, reading, held, paused, wakes, resumedAt>>

Done ==
  \* Every piece is delivered and taken: nothing more happens.
  /\ \A l \in Links : left[l] = 0
  /\ held = 0 /\ epc = "wait"
  /\ UNCHANGED vars

Next ==
  \* One step of some host thread, or of the endpoint.
  \/ \E l \in Links : HostTake(l) \/ HostCheck(l) \/ HostPause(l) \/ HostWake(l)
  \/ EndTake \/ EndWake \/ EndSweep \/ EndClear
  \/ Done

Spec ==
  \* Every thread that can step eventually does.
  /\ Init /\ [][Next]_vars
  /\ \A l \in Links : WF_vars(HostTake(l)) /\ WF_vars(HostCheck(l))
                     /\ WF_vars(HostPause(l)) /\ WF_vars(HostWake(l))
  /\ WF_vars(EndTake) /\ WF_vars(EndWake) /\ WF_vars(EndSweep)
  /\ WF_vars(EndClear)

INV_ResumeWithRoom ==
  \* A paused link is resumed only once the node has room: at most
  \* RESUME_AT pieces waited when it was.
  resumedAt = NoResume \/ resumedAt <= ResumeAt

INV_OneWake ==
  \* At most one wake waits, and only while the flag says one is out.
  wakes = 1 => pending

LIVE_AllDelivered ==
  \* Every piece every link has is eventually delivered and taken.
  <>(\A l \in Links : left[l] = 0 /\ held = 0)
====
