---- MODULE ViewSwitchWait ----
\* The story. On a node that holds only a view, and none of what the view
\* reads, a refresh is a pull from another node: a "switch". The user's
\* refresh call waits until the switch ends. A switch may run for a very long
\* time, so whatever ends it must also tell the waiting call.
\*
\* Who acts: the refresh, which waits; the pull, which may complete the switch;
\* and users, who may activate another definition of the view, truncate the
\* view, delete it, or shut the node down.
\*
\* What can go wrong: something ends the switch and nobody tells the refresh,
\* which then waits forever. A delete that only removes the view leaves no view
\* to look the switch up by. A truncate removes the output in one transaction
\* and finishes its own record in another: if the second fails and the truncate
\* reports its error at once, it forgets to tell. A node that closes ends the
\* pull, and nothing is left that could ever complete the switch. And a refresh
\* that looks up the view's newest switch, rather than keep hold of its own,
\* finds another one when a user activated another definition just before it
\* looked: it then reports how that other switch ended.
\*
\* What must never happen: everything has settled, the switch no longer runs,
\* and the refresh still waits (INV_NoLostWaiter); or the refresh is told the
\* switch completed when something else ended it (INV_ToldTheTruth).
\*
\* Code it models:
\*   crates/database/db/src/view/switch_run.rs DB::wait_view_switches (Hear, HearClose)
\*   crates/database/db/src/view/switch_run.rs DB::complete_view_switch (Complete)
\*   crates/database/db/src/view/switch_run.rs DB::settle_view_switches (Tell)
\*   crates/database/db/src/collection/ops/truncate/mod.rs DB::truncate (Truncate, Record)
\*   crates/database/db/src/collection/ops/version.rs DeleteVersions (Delete)
\*   crates/database/db/src/collection/ops/delete.rs DeleteCollection (Delete)
\*   crates/database/views/src/switch_wait.rs SwitchWaits::end, SwitchWaits::end_latest
\*   crates/database/views/src/switch_wait.rs SwitchWaits::started, whose wait the refresh keeps (TakeHold)
EXTENDS Naturals

CONSTANTS
  DeleteTells,    \* TRUE: a delete's commit ends the wait | FALSE (bug): it only removes the view
  TruncateTells,  \* "Always": a truncate tells once its transaction committed | "OnSuccess" (bug): only when its record is written too
  Follows,        \* "Own": the refresh keeps the switch it started or joined | "Latest" (bug): it looks up the view's newest
  HearsClose      \* TRUE: a wait also ends when the node closes | FALSE (bug): it listens to the switch alone

\* The constants take sensible values.
ASSUME /\ {DeleteTells, HearsClose} \subseteq BOOLEAN /\ TruncateTells \in {"Always", "OnSuccess"}
       \* Which switch the refresh follows.
       /\ Follows \in {"Own", "Latest"}

VARIABLES
  switch,   \* what became of the refresh's own switch: "running", or what ended it
  newer,    \* the switch an activation started after it: "none", "running" or "completed"
  holds,    \* the switch the refresh waits on: "none" yet, "own" or "newer"
  untold,   \* whether the ending still has to be told to the refresh
  record,   \* the truncate's own record: "none", "open" until it is written or fails, "done"
  open,     \* whether the node is open
  told,     \* what the refresh can hear: "nothing", or what ended the switch
  refresh   \* the refresh: "waiting", or what it returned with

\* Every variable.
vars == <<switch, newer, holds, untold, record, open, told, refresh>>

\* The ways a switch ends.
Ends == {"completed", "activated", "truncated", "deleted"}

\* What each variable may hold.
TypeOK ==
  \* The switch runs or ended one way.
  /\ switch \in {"running"} \cup Ends
  \* The newer switch and the refresh's hold are in one of their states.
  /\ newer \in {"none", "running", "completed"} /\ holds \in {"none", "own", "newer"}
  \* The answers are yes or no.
  /\ {untold, open} \subseteq BOOLEAN
  \* The truncate's record is in one of its states.
  /\ record \in {"none", "open", "done"}
  \* What was told is nothing or an ending.
  /\ told \in {"nothing"} \cup Ends
  \* The refresh waits, or returned with an ending, or because the node closed.
  /\ refresh \in {"waiting", "closed"} \cup Ends

\* The refresh has started the switch and waits.
Init ==
  \* The switch runs and nothing has ended it.
  /\ switch = "running" /\ untold = FALSE /\ record = "none"
  \* No other switch, and the refresh has yet to take hold of one.
  /\ newer = "none" /\ holds = "none"
  \* The node is open, and the refresh has heard nothing.
  /\ open = TRUE /\ told = "nothing" /\ refresh = "waiting"

\* The pull completes the switch; its commit tells the refresh.
Complete ==
  \* Only a running switch of an open node completes.
  /\ open /\ switch = "running"
  /\ switch' = "completed" /\ told' = "completed"
  \* Nothing is left to tell.
  /\ UNCHANGED <<untold, record, open, refresh, newer, holds>>

\* A user activates another definition: the switch ends, and the build that
\* activation owes tells of it a moment later. A switch to the other definition starts.
Activate ==
  \* Only a running switch of an open node is replaced.
  /\ open /\ switch = "running"
  /\ switch' = "activated" /\ untold' = TRUE /\ newer' = "running"
  \* The refresh hears of it later.
  /\ UNCHANGED <<record, open, told, refresh, holds>>

\* A user truncates the view: its transaction ends the switch, and the
\* truncate's own record is written after it.
Truncate ==
  \* Only a running switch of an open node is ended by it.
  /\ open /\ switch = "running"
  /\ switch' = "truncated" /\ record' = "open"
  \* The refresh hears of it later.
  /\ UNCHANGED <<untold, open, told, refresh, newer, holds>>

\* The truncate writes its record, or fails to: `ok` says which.
Record(ok) ==
  \* The record is being written.
  /\ open /\ record = "open" /\ record' = "done"
  \* It goes on to tell, unless it failed and the bug has it leave early.
  /\ untold' = (ok \/ TruncateTells = "Always")
  \* The switch had ended already.
  /\ UNCHANGED <<switch, open, told, refresh, newer, holds>>

\* A user deletes the view; its commit tells the refresh, unless the bug is planted.
Delete ==
  \* Only a running switch of an open node is ended by it.
  /\ open /\ switch = "running"
  /\ switch' = "deleted"
  /\ told' = IF DeleteTells THEN "deleted" ELSE told
  \* Nobody comes back to tell later: the view is gone.
  /\ UNCHANGED <<untold, record, open, refresh, newer, holds>>

\* An ending that was still to be told is told.
Tell ==
  \* There is one, and the node is open.
  /\ open /\ untold /\ untold' = FALSE
  /\ told' = switch
  \* Nothing else changes.
  /\ UNCHANGED <<switch, record, open, refresh, newer, holds>>

\* The node starts to close; whatever still ran on it stops there.
Close ==
  \* Once.
  /\ open /\ open' = FALSE
  \* What was told stays told.
  /\ UNCHANGED <<switch, untold, record, told, refresh, newer, holds>>

\* The pull completes the newer switch.
CompleteNewer ==
  \* Only a running switch of an open node completes.
  /\ open /\ newer = "running" /\ newer' = "completed"
  \* The refresh's own switch had ended already.
  /\ UNCHANGED <<switch, untold, record, open, told, refresh, holds>>

\* The refresh, whose switch started a moment ago, takes hold of what it waits on.
TakeHold ==
  \* Once.
  /\ refresh = "waiting" /\ holds = "none"
  \* Its own switch, or in the bug the newest there is.
  /\ holds' = IF Follows = "Latest" /\ newer /= "none" THEN "newer" ELSE "own"
  \* Nothing else changes.
  /\ UNCHANGED <<switch, untold, record, open, told, refresh, newer>>

\* What the refresh can hear from the switch it holds.
Heard ==
  CASE holds = "own" -> told                                                \* how its own switch ended
    [] holds = "newer" -> IF newer = "completed" THEN newer ELSE "nothing"  \* how the other one did
    [] OTHER -> "nothing"                                                   \* it holds none yet

\* The refresh hears what ended the switch it holds and returns.
Hear ==
  \* It waits and there is something to hear.
  /\ refresh = "waiting" /\ Heard /= "nothing"
  /\ refresh' = Heard
  \* Hearing changes nothing else.
  /\ UNCHANGED <<switch, untold, record, open, told, newer, holds>>

\* The refresh hears that the node closes and returns.
HearClose ==
  \* It waits, the node closes, and the wait listens to that.
  /\ HearsClose /\ refresh = "waiting" /\ holds /= "none" /\ ~open
  /\ refresh' = "closed"
  \* Hearing changes nothing else.
  /\ UNCHANGED <<switch, untold, record, open, told, newer, holds>>

\* Any one of the steps above.
Next ==
  \* The switch ends one way or another.
  \/ Complete \/ Activate \/ Truncate \/ Delete
  \* A truncate's record is written or fails.
  \/ \E ok \in BOOLEAN : Record(ok)
  \* The ending is told, the node closes, or the refresh hears.
  \/ Tell \/ Close \/ Hear \/ HearClose
  \* The refresh takes hold of a switch, or the newer one completes.
  \/ TakeHold \/ CompleteNewer

\* Every run starts at Init and takes these steps.
Spec == Init /\ [][Next]_vars

\* Whether something can still end the refresh's wait: the switch runs on an
\* open node, its ending is still to be told, or there is something to hear.
CanStillEnd ==
  \* The node is open and the switch, its telling or the truncate goes on.
  \/ open /\ (switch = "running" \/ untold \/ record = "open")
  \* The refresh has something to hear.
  \/ told /= "nothing" \/ (HearsClose /\ ~open)

\* A refresh that waits always has something that can still end its wait.
INV_NoLostWaiter == refresh = "waiting" => CanStillEnd

\* A refresh returns with what really ended its switch, never with a success
\* the switch did not have.
INV_ToldTheTruth == refresh \in Ends => refresh = switch
====
