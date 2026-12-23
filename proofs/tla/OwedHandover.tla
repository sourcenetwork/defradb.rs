---- MODULE OwedHandover ----
\* The story: some kinds of owed work have a lane per target, and a small task
\* in front of the lanes, the router (OwedLanes.tla). Writes ask the router. The
\* router hands the request to the target's lane, which it opens if there is
\* none, and the lane does the work. A lane whose target is dropped ends, and
\* what it was asked meanwhile goes back to the router. Someone reads the status
\* to see whether the target still waits. The read looks at the lane and at the
\* router's requests, one after the other, while the request moves between them.
\*
\* The router gives the request to the lane before it drops it from its own, and
\* takes it back before it removes the lane. So at every moment a target that
\* waits is with the router or in its lane. A read can still look at the lane too
\* early and at the router too late. So each handover gets a number, and the lane
\* keeps its last one. A read notes the number first and counts every target
\* whose lane shows a higher one: it was asked for while the read ran. A request
\* that goes back has no lane to keep a number in, so the read starts again.
\* That is rare: the target was dropped and added again. A handover is not rare,
\* and never makes a read start again.
\*
\* Who acts: writes, a user who drops the target and adds it again, the one task
\* that runs the router and the lanes a step at a time, and one reader. One
\* target is enough: the read asks the same question of each. A lane takes a
\* request and shows it in one step here, and a read sees a lane's requests and
\* its board in one step: OwedStatus.tla is about those.
\*
\* What must never happen: a target owes asked-for work and is nowhere; a read
\* says nothing waits although the target owed work at every moment of that
\* read; a busy router keeps a read from its answer.
\*
\* Code it models:
\*   crates/database/db/src/owed/lanes.rs   Crowd::hand_over, Crowd::give (Give, Number, Stamp, Take),
\*                                          Crowd::end, Crowd::give_back (Ask, Mark, Empty, Remove),
\*                                          Crowd::status, Crowd::settled, Crowd::read (the reader)
\*   crates/database/db/src/owed/crowd.rs   Router::route (Route), Router::ended (Ended),
\*                                          Router::open_all (Sweep)
\*   crates/database/db/src/owed/pass.rs    pass (Pass, List, TurnDone, TurnMore, Hide)
EXTENDS Naturals, Sequences

CONSTANTS
  MaxWrites,  \* how many writes may commit
  MaxDrops,   \* how many times the target may be dropped
  MaxMore,    \* how many turns may leave work
  Bug         \* "None" for the design, or the one thing that is broken

\* The bugs each RED configuration plants one of.
ASSUME Bug \in {"None", "TakeFirst", "OpenUnasked", "RouterLists", "TwoTasks", "RemoveFirst",
                "IgnoreNumbers", "NumberEarly", "StampLate", "NoteLate", "RouterFirst",
                "TrustReturn", "MarkLate", "RestartOnMove"}

VARIABLES
  writes,    \* how many writes committed
  drops,     \* how many times the target was dropped
  mores,     \* how many turns left work
  there,     \* whether the target is there, not dropped
  owes,      \* whether it owes work someone asked for
  root,      \* whether it is in the router's requests
  lane,      \* its lane: "None", "New", "Wait", "List", "Turn", "Hide" or "Ending"
  gen,       \* how many lanes it had so far
  asked,     \* whether it is in its lane's requests
  shown,     \* whether its lane's board shows it
  given,     \* the number of the last handover
  stamp,     \* the number its lane keeps
  returned,  \* how many requests went back to the router
  todo,      \* the steps the router is in the middle of
  rd,        \* the steps the read still has to make, <<>> when nobody reads
  was,       \* the number the read noted
  back,      \* the count of returned requests it noted
  rgen,      \* which lane it found, 0 for none
  found,     \* whether it found the target waiting
  again,     \* how many times it started again
  calm       \* whether the target owed nothing at some moment of the read

\* What each step leaves alone, in groups.
world == <<writes, drops, mores, there>>
laneState == <<lane, gen, asked, shown, stamp>>
counts == <<given, returned>>
read == <<rd, was, back, rgen, found, again>>

\* Every variable.
vars == <<world, owes, root, laneState, counts, todo, read, calm>>

\* Nothing is owed, no lane is open and nobody reads.
Init ==
  /\ writes = 0 /\ drops = 0 /\ mores = 0   \* nothing happened yet
  /\ there = TRUE /\ owes = FALSE           \* the target is there and owes nothing
  /\ root = FALSE                           \* nobody asked
  /\ lane = "None" /\ gen = 0               \* no lane
  /\ asked = FALSE /\ shown = FALSE         \* so nothing in it
  /\ given = 0 /\ stamp = 0 /\ returned = 0 \* no handover yet
  /\ todo = <<>>                            \* the router is in the middle of nothing
  /\ rd = <<>> /\ was = 0 /\ back = 0 /\ rgen = 0   \* nobody reads
  /\ found = FALSE /\ again = 0             \* so nothing was found
  /\ calm = TRUE                            \* and nothing is owed

\* A write commits: it owes work, and its commit asks the router.
Write ==
  /\ there /\ writes < MaxWrites         \* a target that is there, a bounded number of writes
  /\ writes' = writes + 1                \* one more
  /\ owes' = TRUE /\ root' = TRUE        \* work, and the request for it
  /\ UNCHANGED <<drops, mores, there, laneState, counts, todo, read>>

\* A user drops the target, and its log goes with it.
Drop ==
  /\ there /\ drops < MaxDrops           \* a bounded number of times
  /\ drops' = drops + 1                  \* one more
  /\ there' = FALSE /\ owes' = FALSE     \* it is gone and owes nothing
  /\ UNCHANGED <<writes, mores, root, laneState, counts, todo, read>>

\* A user adds the target again.
Add ==
  /\ ~there                              \* it was dropped
  /\ there' = TRUE                       \* and is back
  /\ UNCHANGED <<writes, drops, mores, owes, root, laneState, counts, todo, read>>

\* The router is in the middle of nothing.
Idle == todo = <<>>

\* The steps of one handover, in order.
Handover ==
  CASE Bug = "TakeFirst"   -> <<"Take", "Give", "Number", "Stamp">>   \* the bug drops the request first
    [] Bug = "NumberEarly" -> <<"Number", "Stamp", "Give", "Take">>   \* the bug numbers it before it gives it
    [] Bug = "StampLate"   -> <<"Give", "Take", "Number", "Stamp">>   \* the bug numbers it after it dropped it
    [] Bug = "OpenUnasked" /\ lane = "None" -> <<"Take">>             \* the bug gives a new lane nothing
    [] OTHER               -> <<"Give", "Number", "Stamp", "Take">>   \* the design

\* The router wakes for the request. It opens a lane if there is none, whether
\* the target is there or not: the lane finds out. The bug looks for itself, and
\* drops the request of a target it did not find.
Route ==
  /\ Idle /\ root                        \* nothing else to do, and a request
  /\ IF Bug = "RouterLists" /\ lane = "None" /\ ~there
     THEN /\ todo' = <<"Take">>          \* the bug: not there, so forget the request
          /\ UNCHANGED laneState
     ELSE /\ todo' = Handover            \* the steps to make
          /\ IF lane = "None"
             THEN /\ lane' = "New" /\ gen' = gen + 1             \* a new lane
                  /\ asked' = FALSE /\ shown' = FALSE /\ stamp' = 0   \* with nothing in it
             ELSE UNCHANGED laneState    \* the lane it has
  /\ UNCHANGED <<world, owes, root, counts, read>>

\* The router's sweep opens a lane for a target that is there and has none.
Sweep ==
  /\ Idle /\ lane = "None" /\ there      \* nothing else to do, and no lane
  /\ lane' = "New" /\ gen' = gen + 1     \* a new lane
  /\ asked' = FALSE /\ shown' = FALSE /\ stamp' = 0   \* with nothing in it
  /\ UNCHANGED <<world, owes, root, counts, todo, read>>

\* The router makes the next step it is in the middle of, if it is this one.
Step(name) == todo # <<>> /\ Head(todo) = name /\ todo' = Tail(todo)

\* The lane gets the request.
Give ==
  /\ Step("Give")
  /\ asked' = TRUE                       \* it is in the lane
  /\ UNCHANGED <<world, owes, root, lane, gen, shown, stamp, counts, read>>

\* The handover gets the next number.
Number ==
  /\ Step("Number")
  /\ given' = given + 1                  \* one more handover
  /\ UNCHANGED <<world, owes, root, laneState, returned, read>>

\* The lane keeps that number.
Stamp ==
  /\ Step("Stamp")
  /\ stamp' = given                      \* its last handover
  /\ UNCHANGED <<world, owes, root, lane, gen, asked, shown, counts, read>>

\* The request leaves the router.
Take ==
  /\ Step("Take")
  /\ root' = FALSE                       \* the lane has it now
  /\ UNCHANGED <<world, owes, laneState, counts, read>>

\* The router sees that the lane ended. What the lane was asked meanwhile goes
\* back first, then the lane goes.
Ended ==
  /\ Idle /\ lane = "Ending"             \* nothing else to do, and an ended lane
  /\ todo' = CASE ~asked              -> <<"Remove">>                            \* nothing to give back
               [] Bug = "RemoveFirst" -> <<"Remove", "Ask", "Mark">>             \* the bug removes the lane first
               [] Bug = "MarkLate"    -> <<"Ask", "Empty", "Remove", "Mark">>    \* the bug tells the reads last
               [] OTHER               -> <<"Ask", "Mark", "Empty", "Remove">>    \* the design
  /\ UNCHANGED <<world, owes, root, laneState, counts, read>>

\* The router asks itself for the target again.
Ask ==
  /\ Step("Ask")
  /\ root' = TRUE                        \* it is with the router
  /\ UNCHANGED <<world, owes, laneState, counts, read>>

\* It tells the reads that a request went back.
Mark ==
  /\ Step("Mark")
  /\ returned' = returned + 1            \* one more
  /\ UNCHANGED <<world, owes, root, laneState, given, read>>

\* The request leaves the lane that ended.
Empty ==
  /\ Step("Empty")
  /\ asked' = FALSE                      \* the router has it now
  /\ UNCHANGED <<world, owes, root, lane, gen, shown, stamp, counts, read>>

\* The lane goes, with what is left in it.
Remove ==
  /\ Step("Remove")
  /\ lane' = "None"                      \* there is no lane
  /\ asked' = FALSE /\ shown' = FALSE /\ stamp' = 0   \* and nothing in it
  /\ UNCHANGED <<world, owes, root, gen, counts, read>>

\* One task runs the router and the lanes, so no lane runs in the middle of what
\* the router does. The bug gives the lanes tasks of their own.
LaneMay == Idle \/ Bug = "TwoTasks"

\* A pass starts, for a request, for the sweep, or as the first of a new lane.
\* It takes the request and shows it.
Pass ==
  /\ LaneMay /\ lane \in {"New", "Wait"} \* the lane does nothing
  /\ shown' = asked /\ asked' = FALSE    \* the request is on the board now
  /\ lane' = "List"                      \* does the target exist?
  /\ UNCHANGED <<world, owes, root, gen, stamp, counts, todo, read>>

\* The pass looks for its target. If it was dropped, the lane is over.
List ==
  /\ LaneMay /\ lane = "List"            \* time to look
  /\ lane' = IF there THEN "Turn" ELSE "Ending"   \* a turn, or the end
  /\ shown' = (shown /\ there)           \* a dropped target is not shown
  /\ UNCHANGED <<world, owes, root, gen, asked, stamp, counts, todo, read>>

\* The turn did the work it saw. It may have missed what a write that is still
\* asked for added meanwhile.
TurnDone ==
  /\ LaneMay /\ lane = "Turn"            \* the turn runs
  /\ owes' \in (IF owes /\ (root \/ asked) THEN BOOLEAN ELSE {FALSE})   \* all of it, or all but the newest
  /\ lane' = "Hide"                      \* the target was visited
  /\ UNCHANGED <<world, root, gen, asked, shown, stamp, counts, todo, read>>

\* The turn left work and asks the lane for it again.
TurnMore ==
  /\ LaneMay /\ lane = "Turn" /\ mores < MaxMore   \* the turn runs, a bounded number of times
  /\ mores' = mores + 1                  \* one more
  /\ asked' = TRUE                       \* asked again, before the board changes
  /\ lane' = "Hide"                      \* the target was visited
  /\ UNCHANGED <<writes, drops, there, owes, root, gen, shown, stamp, counts, todo, read>>

\* The target leaves the board.
Hide ==
  /\ LaneMay /\ lane = "Hide"            \* it was visited
  /\ shown' = FALSE                      \* so it is not shown
  /\ lane' = "Wait"                      \* and the lane waits
  /\ UNCHANGED <<world, owes, root, gen, asked, stamp, counts, todo, read>>

\* The steps of one read, in order.
Reading ==
  CASE Bug = "RouterFirst" -> <<"Back", "Note", "Router", "Find", "Look", "Compare", "Check">>   \* the bug asks the router first
    [] Bug = "NoteLate"    -> <<"Back", "Find", "Look", "Note", "Router", "Compare", "Check">>   \* the bug notes the number too late
    [] OTHER               -> <<"Back", "Note", "Find", "Look", "Router", "Compare", "Check">>   \* the design

\* The read makes its next step, if it is this one.
ReadStep(name) == rd # <<>> /\ Head(rd) = name /\ rd' = Tail(rd)

\* What a read leaves alone.
others == <<world, owes, root, laneState, counts, todo>>

\* Someone starts a read.
Begin ==
  /\ rd = <<>>                           \* nobody reads
  /\ rd' = Reading /\ again' = 0         \* all its steps are ahead
  /\ UNCHANGED <<was, back, rgen, found>>
  /\ UNCHANGED others

\* It notes how many requests went back so far, and forgets an earlier try.
ReadBack ==
  /\ ReadStep("Back")
  /\ back' = returned /\ found' = FALSE  \* from scratch
  /\ UNCHANGED <<was, rgen, again>>
  /\ UNCHANGED others

\* It notes the number of the last handover.
ReadNote ==
  /\ ReadStep("Note")
  /\ was' = given                        \* higher ones happen during the read
  /\ UNCHANGED <<back, rgen, found, again>>
  /\ UNCHANGED others

\* It finds the lane.
ReadFind ==
  /\ ReadStep("Find")
  /\ rgen' = IF lane = "None" THEN 0 ELSE gen   \* this lane, or none
  /\ UNCHANGED <<was, back, found, again>>
  /\ UNCHANGED others

\* It looks into the lane it found. One that was removed since holds nothing.
ReadLook ==
  /\ ReadStep("Look")
  /\ found' = (found \/ (rgen # 0 /\ rgen = gen /\ lane # "None" /\ (asked \/ shown)))
  /\ rgen' = 0                           \* it needs the lane no more
  /\ UNCHANGED <<was, back, again>>
  /\ UNCHANGED others

\* It looks at the router's requests.
ReadRouter ==
  /\ ReadStep("Router")
  /\ found' = (found \/ root)            \* asked for, and not handed over
  /\ UNCHANGED <<was, back, rgen, again>>
  /\ UNCHANGED others

\* It counts the target if its lane keeps a higher number than the one noted.
ReadCompare ==
  /\ ReadStep("Compare")
  /\ found' = (found \/ (Bug # "IgnoreNumbers" /\ lane # "None" /\ stamp > was))   \* the bug does not look
  /\ UNCHANGED <<was, back, rgen, again>>
  /\ UNCHANGED others

\* Whether the read can trust what it saw.
Trusted ==
  /\ Bug = "TrustReturn" \/ back = returned          \* no request went back, or the bug does not care
  /\ Bug = "RestartOnMove" => was = given            \* the bug also wants no handover

\* It answers, or starts again.
ReadCheck ==
  /\ rd # <<>> /\ Head(rd) = "Check"     \* the last step
  /\ IF Trusted
     THEN rd' = <<"Done">> /\ UNCHANGED again     \* the answer
     ELSE rd' = Reading /\ again' = again + 1     \* once more
  /\ UNCHANGED <<was, back, rgen, found>>
  /\ UNCHANGED others

\* The answer is out, nobody reads, and what the read noted is forgotten.
Over ==
  /\ ReadStep("Done")
  /\ was' = 0 /\ back' = 0 /\ rgen' = 0 /\ found' = FALSE /\ again' = 0   \* as if it never was
  /\ UNCHANGED others

\* Any one step happens next. A read that begins looks at that moment only,
\* every other step adds its own moment to the read there is.
Next ==
  \/ Begin /\ calm' = ~owes              \* the first moment of a read
  \/ /\ \/ Write \/ Drop \/ Add
        \/ Route \/ Sweep \/ Give \/ Number \/ Stamp \/ Take
        \/ Ended \/ Ask \/ Mark \/ Empty \/ Remove
        \/ Pass \/ List \/ TurnDone \/ TurnMore \/ Hide
        \/ ReadBack \/ ReadNote \/ ReadFind \/ ReadLook \/ ReadRouter \/ ReadCompare
        \/ ReadCheck \/ Over
     /\ calm' = (rd' = <<>> \/ calm \/ ~owes')   \* one more moment, if someone reads

\* Start in Init, take any steps.
Spec == Init /\ [][Next]_vars

\* Keeps the run finite: the router's sweep may open any number of lanes.
Bounded == gen <= MaxDrops + 2

\* A target that owes asked-for work is with the router or in its lane.
INV_Somewhere == owes => (root \/ (lane # "None" /\ (asked \/ shown)))

\* A read that says nothing waits met a moment when nothing was owed.
INV_NoFalseCalm == (rd = <<"Done">> /\ ~found) => calm

\* A read starts again at most once for each request that went back, however
\* many handovers it meets.
INV_FewRestarts == again <= returned
====
