---- MODULE OwedLanes ----
\* The story: some kinds of owed work wait on the network, such as asking a
\* model for the vectors of a collection's chunks. One collection's model may
\* hang. So each collection (a target here) has a lane of its own: a drain with
\* its own requests, timers and memory, as OwedWork.tla describes one. A small
\* task in front of them, the router, takes the targets that commits ask for
\* and hands each to its lane, opening a lane for a target it has none for.
\* A lane whose target is dropped ends.
\*
\* At most `Slots` lanes work at the same time, so memory and requests stay
\* bounded. A lane waits for a slot before each turn. A target whose last turn
\* failed may hold only `SlowSlots` of them, so targets that always hang leave
\* room for those that work.
\*
\* Who acts: writers that owe a target work and ask for it; the router; each
\* lane; a user who drops a target and adds it again; the targets in `Hangs`,
\* whose turns start and never end.
\*
\* What must never happen: work someone asked for is forgotten (the router took
\* the request, and the lane it handed it to had just ended); more turns run at
\* once than there are slots; a lane takes a request of another lane's target.
\* And a target that works is always drained in the end, however many hang.
\*
\* Code it models:
\*   crates/database/db/src/owed/crowd.rs   Router::route (Route), Router::ended (Ended),
\*                                          Only::turn (Start, the slots)
\*   crates/database/db/src/owed/lanes.rs   Crowd::hand_over (Route), Crowd::end (Ended), one step
\*                                          each here; OwedHandover.tla takes them apart
\*   crates/database/db/src/owed/start.rs   Lane::run (Start, Ends; one lane, see OwedWork.tla)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Targets,      \* the targets
  Hangs,        \* those whose turns never end
  Slow,         \* those whose last turn had failed before
  Slots,        \* how many turns may run at once
  SlowSlots,    \* how many of those a target that failed may hold
  Lanes,        \* "PerTarget": a lane per target | "One": one lane, a turn at a time (the bug)
  Reroute,      \* "On": requests of a lane that ended go back to the router | "Off": they are lost
  Own           \* "On": a lane takes only its own target's requests | "Off": it takes any

\* Hanging and failed targets are targets, and at least one target works.
ASSUME Hangs \subseteq Targets /\ Slow \subseteq Targets /\ Hangs # Targets
\* There is a slot, and slow targets get at least one.
ASSUME Slots \in Nat /\ SlowSlots \in Nat /\ 1 <= SlowSlots /\ SlowSlots <= Slots
\* Each switch takes one of its values.
ASSUME Lanes \in {"PerTarget", "One"} /\ Reroute \in {"On", "Off"} /\ Own \in {"On", "Off"}

VARIABLES
  there,     \* the targets that are not dropped
  owed,      \* the targets that owe work
  root,      \* the targets asked for that the router has not taken
  lane,      \* the targets with a lane
  asked,     \* the requests each lane has not taken
  running,   \* the targets whose turn holds a slot
  ending,    \* the targets whose lane found them dropped and is about to end
  drops,     \* how many times a target was dropped (one is enough to explore)
  stolen     \* whether a lane ever took a request of another lane's target

\* Every variable.
vars == <<there, owed, root, lane, asked, running, ending, drops, stolen>>

\* Every target is there, nothing is owed, no lane is open.
Init ==
  /\ there = Targets                     \* nothing is dropped
  /\ owed = {}                           \* no work yet
  /\ root = {} /\ lane = {}              \* nothing asked, no lane
  /\ asked = [t \in Targets |-> {}]      \* so no lane was asked anything
  /\ running = {} /\ ending = {}         \* nothing runs, nothing ends
  /\ drops = 0 /\ stolen = FALSE         \* nothing happened yet

\* A write commits: it owes t work, and its commit asks for t.
Write(t) ==
  /\ t \in there                         \* a target that is there
  /\ owed' = owed \cup {t}               \* owes work
  /\ root' = root \cup {t}               \* and is asked for
  /\ UNCHANGED <<there, lane, asked, running, ending, drops, stolen>>

\* A user drops t, and its log goes with it.
Drop(t) ==
  /\ t \in there /\ drops = 0            \* once
  /\ t \notin Hangs                      \* a target that works, so its lane may end
  /\ there' = there \ {t}                \* it is gone
  /\ owed' = owed \ {t}                  \* and owes nothing
  /\ drops' = 1
  /\ UNCHANGED <<root, lane, asked, running, ending, stolen>>

\* A user adds t again.
Add(t) ==
  /\ t \notin there                      \* a dropped target
  /\ there' = there \cup {t}             \* is back
  /\ UNCHANGED <<owed, root, lane, asked, running, ending, drops, stolen>>

\* The router hands the request for t to t's lane, which it opens when there is
\* none, also for a target that is dropped: the lane finds that out. A new lane
\* tries its target before it waits for requests.
Route(t) ==
  /\ t \in root                          \* t was asked for
  /\ root' = root \ {t}                  \* the router takes it
  /\ asked' = [asked EXCEPT ![t] = @ \cup {t}]   \* and the lane gets it
  /\ lane' = lane \cup {t}               \* which is open now
  /\ UNCHANGED <<there, owed, running, ending, drops, stolen>>

\* How many targets that failed before run now.
SlowRunning == Cardinality(running \cap Slow)

\* Whether a turn of t may take a slot.
Free(t) ==
  /\ Cardinality(running) < (IF Lanes = "One" THEN 1 ELSE Slots)   \* a slot is free, or the one lane is
  /\ t \in Slow => SlowRunning < SlowSlots                        \* and one a failed target may have

\* Lane t takes its requests and starts a turn, or finds its target dropped.
Start(t) ==
  /\ t \in lane \ (running \cup ending)  \* an open lane that does nothing
  /\ asked[t] # {}                       \* with a request
  /\ IF t \notin there
     THEN /\ ending' = ending \cup {t}   \* dropped: the lane is about to end
          /\ UNCHANGED <<running, asked, root, stolen>>
     ELSE /\ Free(t)                     \* there, and a slot is free
          /\ running' = running \cup {t} \* the turn runs
          /\ IF Own = "On"
             THEN /\ asked' = [asked EXCEPT ![t] = {}]   \* with its own requests
                  /\ UNCHANGED <<root, stolen>>
             ELSE /\ asked' = [asked EXCEPT ![t] = {}]   \* the bug: with everybody's
                  /\ stolen' = (stolen \/ root \ {t} # {})
                  /\ root' = {}
          /\ UNCHANGED ending
  /\ UNCHANGED <<there, owed, lane, drops>>

\* The turn of t ends: its work is done. A hanging one never gets here.
Ends(t) ==
  /\ t \in running \ Hangs               \* a running turn that can end
  /\ running' = running \ {t}            \* gives its slot back
  /\ owed' = owed \ {t}                  \* and left nothing owed
  /\ UNCHANGED <<there, root, lane, asked, ending, drops, stolen>>

\* A lane that found its target dropped ends. What it was asked meanwhile goes
\* back to the router, or (the bug) with it.
Ended(t) ==
  /\ t \in ending                        \* it is about to end
  /\ ending' = ending \ {t}              \* it ends
  /\ lane' = lane \ {t}                  \* there is no lane for t
  /\ root' = IF Reroute = "On" THEN root \cup asked[t] ELSE root   \* asked for again, in case the target came back
  /\ asked' = [asked EXCEPT ![t] = {}]   \* nothing is left in the lane
  /\ UNCHANGED <<there, owed, running, drops, stolen>>

\* Any one step happens next.
Next ==
  \E t \in Targets :
    Write(t) \/ Drop(t) \/ Add(t) \/ Route(t) \/ Start(t) \/ Ends(t) \/ Ended(t)

\* The router and the lanes keep going. A lane gets the slot it waits for in
\* the end if slots keep coming free: they are handed out in order.
Fairness ==
  \A t \in Targets :
    /\ WF_vars(Route(t)) /\ SF_vars(Start(t)) /\ WF_vars(Ends(t)) /\ WF_vars(Ended(t))

\* Start in Init, take any steps, under the fairness above.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every variable stays in its range.
INV_TypeOK ==
  /\ there \subseteq Targets /\ owed \subseteq Targets   \* targets
  /\ root \subseteq Targets /\ lane \subseteq Targets    \* requests and lanes are theirs
  /\ asked \in [Targets -> SUBSET Targets]               \* each lane was asked for targets
  /\ running \subseteq lane /\ ending \subseteq lane     \* only lanes run and end
  /\ drops \in 0..1 /\ stolen \in BOOLEAN                \* a count and a flag

\* Work a target owes is asked for, or its lane is at it.
INV_OwedKept ==
  \A t \in owed : t \in root \/ asked[t] # {} \/ t \in running

\* No more turns run than there are slots, and no more slow ones than theirs.
INV_Bounded == Cardinality(running) <= Slots /\ SlowRunning <= SlowSlots

\* No lane ever took a request of another lane's target.
INV_OwnRequests == ~stolen

\* A target that works ends up owing nothing, whatever the others do, each
\* time it owes something.
PROP_Drained == \A t \in Targets \ Hangs : ((t \in owed) ~> (t \notin owed))
====
