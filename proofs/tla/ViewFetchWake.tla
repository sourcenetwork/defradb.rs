---- MODULE ViewFetchWake ----
\* THE STORY. A node fetches the rest of a view version from its peers, in
\* rounds. After a round that nobody could answer it waits, up to 10 minutes,
\* before it asks again. The wait must not outlast its reason: when a peer
\* connects, or the version is pushed again, the node asks at once.
\*
\* WHO ACTS. The fetch, which asks, then waits; the one peer that has the
\* version, which connects, goes away, falls ill (it is connected but does not
\* answer), gets well, and pushes the version again; and the connection code,
\* which first lists a new peer as connected and then reports it.
\*
\* WHAT MUST NEVER HAPPEN. The peer connected, or pushed again, and stays here
\* and well, and yet the fetch sleeps on until its timer (PROP_FetchedSoon).
\* The hard case is a report that comes while a round is still running: that
\* round asked before the peer was listed, and nobody waits yet, so the report
\* must be kept for the wait that follows.
\*
\* THE CODE. crates/surfaces/p2p-adapter/src/view_push/wait.rs: FetchWait::end
\* is Tell, FetchWait::wait is Wake and Timer.
\* crates/surfaces/p2p-adapter/src/view_push/intake.rs: PushIntake::fetch is
\* Start and End, PushIntake::peer_connected is Report, PushIntake::spawn_fetch
\* is Push. crates/database/pinc/src/endpoint.rs lists a peer, then reports it.

\* Integers for the count.
EXTENDS Integers

\* MaxChange: how many times the peer connects, leaves, falls ill, gets well or
\* pushes at most, taken together.
CONSTANTS MaxChange
\* The bug switches. GREEN sets every one to TRUE; each RED sets one to FALSE.
\* KeepTold: a report that finds nobody waiting is kept for the next wait.
CONSTANTS KeepTold
\* OnConnect: a peer that connects ends the wait.
CONSTANTS OnConnect
\* OnPush: a version pushed again ends the wait.
CONSTANTS OnPush
\* ListFirst: a peer is listed as connected before it is reported.
CONSTANTS ListFirst

\* The constants hold sensible values.
ASSUME MaxChange \in Nat /\ {KeepTold, OnConnect, OnPush, ListFirst} \subseteq BOOLEAN

VARIABLES
  at,      \* the fetch: "next" (about to ask), "asking", "waiting" or "done"
  asked,   \* the round that runs found the peer listed
  told,    \* a report is kept for the next wait
  listed,  \* the peer is listed as connected
  well,    \* the peer answers when asked
  joining, \* a connection half handled: "no", "report" or "list" is still due
  due,     \* ghost: the peer connected or pushed, and is here and well since
  changes  \* how often the peer changed

\* Every variable.
vars == <<at, asked, told, listed, well, joining, due, changes>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ at \in {"next", "asking", "waiting", "done"}      \* the fetch's places
  /\ joining \in {"no", "report", "list"}              \* what is still due
  /\ {asked, told, listed, well, due} \subseteq BOOLEAN \* yes or no
  /\ changes \in 0..MaxChange                          \* a count

\* At the start the fetch is about to ask, and the peer is away.
Init ==
  /\ at = "next" /\ asked = FALSE /\ told = FALSE      \* nothing asked or told
  /\ listed = FALSE /\ joining = "no" /\ due = FALSE   \* the peer is away
  /\ well \in BOOLEAN /\ changes = 0                   \* it may be ill

\* A round starts: it reads who is connected.
Start ==
  /\ at = "next" /\ at' = "asking" /\ asked' = listed  \* the list as it is now
  /\ UNCHANGED <<told, listed, well, joining, due, changes>> \* nothing else

\* The round ends: the version is here if the peer was asked and answered,
\* else the fetch waits.
End ==
  /\ at = "asking"                                     \* a round runs
  /\ at' = IF asked /\ listed /\ well THEN "done" ELSE "waiting" \* its outcome
  /\ UNCHANGED <<asked, told, listed, well, joining, due, changes>> \* nothing else

\* A kept report ends the wait, and is used up.
Wake ==
  /\ at = "waiting" /\ told /\ at' = "next" /\ told' = FALSE \* ask at once
  /\ UNCHANGED <<asked, listed, well, joining, due, changes>> \* nothing else

\* The timer ends the wait. Nothing promises that it does so soon: it has no
\* fairness below, so the property may not lean on it.
Timer ==
  /\ at = "waiting" /\ at' = "next"                    \* ask again
  /\ UNCHANGED <<asked, told, listed, well, joining, due, changes>> \* nothing else

\* Telling the fetch, when "on" holds (RED KeepTold: lost unless it waits).
Tell(on) == told' = (told \/ (on /\ (KeepTold \/ at = "waiting")))

\* The peer may change once more.
Change == changes < MaxChange /\ changes' = changes + 1

\* The peer connects: it is listed, and its report is due (RED ListFirst: it is
\* reported, and listing it is due).
Connect ==
  /\ Change /\ ~listed /\ joining = "no"               \* it was away
  /\ IF ListFirst
       THEN /\ listed' = TRUE /\ joining' = "report"   \* listed first
            /\ due' = well /\ UNCHANGED told           \* it can be asked now
       ELSE /\ joining' = "list" /\ Tell(OnConnect)    \* reported first
            /\ UNCHANGED <<listed, due>>               \* not to be asked yet
  /\ UNCHANGED <<at, asked, well>>                     \* nothing else

\* The other half of connecting.
Report ==
  /\ joining # "no" /\ joining' = "no"                 \* one half is due
  /\ IF joining = "report"
       THEN Tell(OnConnect) /\ UNCHANGED <<listed, due>> \* the report
       ELSE listed' = TRUE /\ due' = well /\ UNCHANGED told \* the listing
  /\ UNCHANGED <<at, asked, well, changes>>            \* nothing else

\* The peer goes away.
Leave ==
  /\ Change /\ listed /\ joining = "no"                \* it was here
  /\ listed' = FALSE /\ due' = FALSE                   \* nothing is promised
  /\ UNCHANGED <<at, asked, told, well, joining>>      \* nothing else

\* The peer falls ill.
Ill ==
  /\ Change /\ well /\ well' = FALSE /\ due' = FALSE   \* nothing is promised
  /\ UNCHANGED <<at, asked, told, listed, joining>>    \* nothing else

\* The peer gets well. Nobody is told: only a push tells.
Heal ==
  /\ Change /\ ~well /\ well' = TRUE                   \* it answers again
  /\ UNCHANGED <<at, asked, told, listed, joining, due>> \* nothing else

\* The peer pushes the version again.
Push ==
  /\ Change /\ listed /\ well /\ due' = TRUE           \* it is here and well
  /\ Tell(OnPush)                                      \* the fetch hears of it
  /\ UNCHANGED <<at, asked, listed, well, joining>>    \* nothing else

\* Every step the system can take.
Next == Start \/ End \/ Wake \/ Timer \/ Connect \/ Report \/ Leave \/ Ill \/ Heal \/ Push

\* The fetch and the connection code keep working; the timer need not fire.
Spec == Init /\ [][Next]_vars /\ WF_vars(Start) /\ WF_vars(End) /\ WF_vars(Wake) /\ WF_vars(Report)

\* Once the peer connected or pushed again and stays here and well, the
\* version is fetched, without the timer.
PROP_FetchedSoon == (<>[]due) => <>(at = "done")
====
