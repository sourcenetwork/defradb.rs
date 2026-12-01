---- MODULE OwedHealth ----
\* The story: one background task does the work writes left owed. Some items
\* fail. The task remembers which ones, so its status can say the target is
\* failing and so it can try them again later. This model is about that memory:
\* an item must not stay in it once its work is done, and must not leave it
\* while it is still owed.
\*
\* Who acts: writes that owe items; the task, which takes turns at one target,
\* a page at a time; someone else who does the same work by hand (an explicit
\* drain); a user who drops the target.
\*
\* A turn is several pages, and each page commits on its own. A page moves an
\* item (its work is done and it leaves the log) or leaves it failing (it stays
\* in the log). A page can also break: the store fails, and the turn ends there
\* with the earlier pages committed. A turn ends well when the log is empty or
\* when only items it already tried are left. It also ends when it used up its
\* pages, without knowing whether more is owed. When the turn ends, the task
\* updates its memory from what the turn did. The status shows how many items
\* the target still owes as far as the task knows: those it remembers as
\* failing. It does not look past its last page to count the rest.
\*
\* What must never happen: an item the task moved still counts as failing,
\* because a later page broke and its result was lost; an item someone else
\* did still counts as failing after a turn saw the log empty; a dropped target
\* still counts as failing after a pass found it gone; an item that failed and
\* is still owed is forgotten; the status shows an item the task moved as still
\* owed, because the turn's last page moved it. Every lane has a memory of its
\* own and forgets only targets its own kinds no longer list, so no lane forgets
\* another's (OwedLanes.tla); this model is about one of them.
\*
\* Code it models:
\*   crates/database/db/src/owed/turn.rs    turn, TurnReport (moved, failed, emptied, broke)
\*   crates/database/db/src/owed/health.rs  Health::turned (items, failed, ran), Health::forget_absent,
\*                                          Health::view (how many items are still owed)
\*   crates/database/db/src/owed/pass.rs    pass (the report noted, the dropped targets forgotten)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Items,      \* the items that can be owed
  MaxOwes,    \* how many times a write may owe an item
  Outcomes,   \* what a broken turn's pages leave behind: "Kept" | "Lost" (the bug) | "Cleared" (the other bug)
  Emptied,    \* "Clears": a turn that saw the log empty forgets every item | "Ignored": it does not
  Gone,       \* "Forgets": a pass that finds the target dropped forgets it | "Keeps": it does not
  Counts      \* what the status shows after a turn used up its pages: "Left" | "Planned" (the bug)

\* Each switch takes one of its values.
ASSUME Outcomes \in {"Kept", "Lost", "Cleared"}
ASSUME Emptied \in {"Clears", "Ignored"}
ASSUME Gone \in {"Forgets", "Keeps"}
ASSUME Counts \in {"Left", "Planned"}

VARIABLES
  log,        \* the items owed
  owes,       \* how many times a write owed an item
  pc,         \* the task: "Idle" or "Turn"
  moved,      \* items the running turn moved
  fails,      \* items the running turn left failing
  planned,    \* the items the running turn's last page took
  memory,     \* the items the task remembers as failing
  shown,      \* the items the status counts as still owed
  broken,     \* whether the task remembers the last turn as broken
  sawEmpty,   \* whether the last turn saw the log empty
  mine,       \* items the task moved and nobody owed since
  stuck,      \* items whose last try failed, still owed since
  dropped,    \* whether the target was dropped
  found       \* whether a pass found it dropped

\* Every variable.
vars == <<log, owes, pc, moved, fails, planned, memory, shown, broken, sawEmpty, mine, stuck, dropped, found>>

\* Nothing is owed and nothing is remembered.
Init ==
  /\ log = {} /\ owes = 0                \* no write yet
  /\ pc = "Idle"                         \* the task is asleep
  /\ moved = {} /\ fails = {}            \* no turn yet
  /\ planned = {}                        \* and no page
  /\ memory = {} /\ broken = FALSE       \* nothing remembered
  /\ shown = {}                          \* and nothing shown
  /\ sawEmpty = FALSE                    \* no turn saw anything
  /\ mine = {} /\ stuck = {}             \* nothing moved, nothing stuck
  /\ dropped = FALSE /\ found = FALSE    \* the target is there

\* A write owes item i.
Owe(i) ==
  /\ ~dropped /\ owes < MaxOwes          \* a target that is there, a bounded number of writes
  /\ owes' = owes + 1                    \* one more write
  /\ log' = log \cup {i}                 \* the item is owed
  /\ mine' = mine \ {i}                  \* what the task did before no longer counts
  /\ UNCHANGED <<pc, moved, fails, planned, memory, shown, broken, sawEmpty, stuck, dropped, found>>

\* Someone else does item i, with no word to the task.
DoneElsewhere(i) ==
  /\ i \in log                           \* it is owed
  /\ log' = log \ {i}                    \* and no longer is
  /\ stuck' = stuck \ {i}                \* so it is not stuck
  /\ UNCHANGED <<owes, pc, moved, fails, planned, memory, shown, broken, sawEmpty, mine, dropped, found>>

\* The task starts a turn.
Start ==
  /\ pc = "Idle" /\ ~dropped             \* asleep, with a target to visit
  /\ pc' = "Turn"                        \* the turn runs
  /\ moved' = {} /\ fails' = {}          \* it did nothing yet
  /\ planned' = {}                       \* and took no page
  /\ UNCHANGED <<log, owes, memory, shown, broken, sawEmpty, mine, stuck, dropped, found>>

\* A page moves item i: its work is done and committed.
Moves(i) ==
  /\ pc = "Turn" /\ i \in log \ fails    \* a turn, an owed item it has not seen fail
  /\ log' = log \ {i}                    \* the item leaves the log
  /\ moved' = moved \cup {i}             \* the turn notes it
  /\ planned' = {i}                      \* this page took it
  /\ mine' = mine \cup {i}               \* the task did it
  /\ stuck' = stuck \ {i}                \* it is not stuck
  /\ UNCHANGED <<owes, pc, fails, memory, shown, broken, sawEmpty, dropped, found>>

\* A page leaves item i failing: it stays owed.
Fails(i) ==
  /\ pc = "Turn" /\ i \in log \ fails    \* a turn, an owed item it has not seen fail
  /\ fails' = fails \cup {i}             \* the turn notes it
  /\ planned' = {i}                      \* this page took it
  /\ stuck' = stuck \cup {i}             \* it is stuck
  /\ UNCHANGED <<log, owes, pc, moved, memory, shown, broken, sawEmpty, mine, dropped, found>>

\* The memory after the turn's items: without the moved ones, with the failing ones.
Noted == (memory \ moved) \cup fails

\* The turn ends well: the log is empty, or every item left failed in this turn.
Ends ==
  /\ pc = "Turn" /\ log \subseteq fails  \* nothing more to try
  /\ pc' = "Idle"                        \* the turn is over
  /\ sawEmpty' = (log = {})              \* whether it saw the log empty
  /\ memory' = IF log = {} /\ Emptied = "Clears" THEN {} ELSE Noted   \* an empty log owes nothing
  /\ shown' = memory'                    \* the status counts what is remembered
  /\ broken' = FALSE                     \* it ran to its end
  /\ UNCHANGED <<log, owes, moved, fails, planned, mine, stuck, dropped, found>>

\* The turn used up its pages: more may be owed, and it does not look.
Stops ==
  /\ pc = "Turn" /\ moved /= {}          \* pages that moved something, or it would have ended
  /\ pc' = "Idle"                        \* the turn is over
  /\ sawEmpty' = FALSE                   \* it did not get to see the log empty
  /\ memory' = Noted                     \* what its pages did counts
  /\ shown' = IF Counts = "Left" THEN memory' ELSE planned   \* the bug: the last page's items, done or not
  /\ broken' = FALSE                     \* it ran to its end
  /\ UNCHANGED <<log, owes, moved, fails, planned, mine, stuck, dropped, found>>

\* A page breaks: the turn ends there, with its earlier pages committed.
Breaks ==
  /\ pc = "Turn"                         \* any page may break
  /\ pc' = "Idle"                        \* the turn is over
  /\ sawEmpty' = FALSE                   \* it did not get to see the log empty
  /\ memory' = CASE Outcomes = "Kept" -> Noted       \* what its pages did counts
                 [] Outcomes = "Lost" -> memory      \* the bug: nothing it did counts
                 [] Outcomes = "Cleared" -> {}       \* the other bug: every item is forgotten
  /\ shown' = memory'                    \* the status counts what is remembered
  /\ broken' = TRUE                      \* the failure is remembered
  /\ UNCHANGED <<log, owes, moved, fails, planned, mine, stuck, dropped, found>>

\* A user drops the target, and its log goes with it.
Drop ==
  /\ pc = "Idle" /\ ~dropped             \* between two turns, once
  /\ dropped' = TRUE                     \* it is gone
  /\ log' = {} /\ stuck' = {}            \* and owes nothing
  /\ UNCHANGED <<owes, pc, moved, fails, planned, memory, shown, broken, sawEmpty, mine, found>>

\* A pass lists the targets and finds this one gone.
Finds ==
  /\ pc = "Idle" /\ dropped /\ ~found    \* dropped, and no pass ran since
  /\ found' = TRUE                       \* this one notices
  /\ IF Gone = "Forgets"
     THEN memory' = {} /\ shown' = {} /\ broken' = FALSE   \* nothing about it is remembered
     ELSE UNCHANGED <<memory, shown, broken>>   \* the bug: no pass visits it again, so it stays
  /\ UNCHANGED <<log, owes, pc, moved, fails, planned, sawEmpty, mine, stuck, dropped>>

\* Any one step happens next.
Next ==
  \/ \E i \in Items : Owe(i) \/ DoneElsewhere(i) \/ Moves(i) \/ Fails(i)
  \/ Start \/ Ends \/ Stops \/ Breaks \/ Drop \/ Finds

\* Start in Init, take any steps.
Spec == Init /\ [][Next]_vars

\* An item the task moved, and nobody owed since, is not remembered as failing.
INV_MovedForgotten == pc = "Idle" => memory \cap mine = {}

\* After a turn that saw the log empty, no item is remembered as failing.
INV_EmptyForgotten == (pc = "Idle" /\ sawEmpty) => memory = {}

\* Once a pass found the target dropped, nothing about it is remembered.
INV_DroppedForgotten == found => (memory = {} /\ shown = {} /\ ~broken)

\* An item whose last try failed, and that is still owed, is remembered.
INV_StuckRemembered == pc = "Idle" => stuck \subseteq memory

\* The status shows no item the task moved and nobody owed since.
INV_ShownOwed == pc = "Idle" => shown \cap mine = {}
====
