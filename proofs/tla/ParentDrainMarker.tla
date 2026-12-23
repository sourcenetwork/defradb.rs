---------------------------- MODULE ParentDrainMarker ----------------------------
\* A relation join sometimes reads its whole parent plan up front, just to learn
\* the parent document IDs, before the read check above it has run. The parent's
\* scan may be routed through a vector index, which fills its page only with
\* rows that read check accepts. During this up-front read the check never runs,
\* so a routed scan would wait for rows that never arrive and widen for ever, or
\* read the wrong page. So the join marks its parent as "being drained", and a
\* marked scan reads the collection directly and never opens the index.
\*
\* Joins nest: the parent of one join can itself be a join that drains its own
\* parent. The inner join's drain begins and ends while the outer one is still
\* running. The scan at the bottom is initialised inside both, and it must stay
\* in direct-read mode until the outermost drain is over.
\*
\* The marker is a counter, one count for every drain still running. A drain
\* ends in one of three ways: it finishes, it fails with an error, or the whole
\* query is cancelled (its future is dropped mid-await, as a query timeout does).
\* On every one of them the join's guard takes its own count down, and only its
\* own, so nothing a finished drain does can disturb a drain still running, and
\* no count is left behind once everything has ended.
\*
\* What must never happen:
\*   - the scan opens the index while a drain is running (it would wait for rows
\*     the skipped read check never accepts);
\*   - a count stays set after every drain has ended (the scan would read the
\*     collection directly for ever, on a plan that is reused).
\*
\* Rust: crates/engine/query/src/plan/scan.rs ScanNode::set_parent_drain,
\* ScanNode::drain_disables_route, ScanNode::init;
\* crates/engine/query/src/plan/type_join/type_join_many/node.rs
\* TypeJoinMany::collect_parent_doc_ids and ParentDrain (begin and drop).
EXTENDS Naturals \* Whole-number counts.

CONSTANT Depth \* How many joins can be nested at most.
CONSTANT Fault \* Which guard to break: "none", "boolMarker", "noGuardOnError" or "noGuardOnCancel".

VARIABLES
  live, \* How many drains are running right now.
  drains, \* The marker on the scan: how many drains it believes are running.
  bad \* Whether the scan ever opened the index while a drain was running.

vars == <<live, drains, bad>>

\* Every variable has its declared kind.
TypeOK ==
  /\ live \in 0..Depth
  /\ drains \in 0..Depth
  /\ bad \in BOOLEAN

\* Nothing is draining and the marker is clear.
Init ==
  /\ live = 0
  /\ drains = 0
  /\ bad = FALSE

\* A join starts draining its parent: one more drain is running and the marker
\* counts it. The "boolMarker" fault is the old single flag: setting it twice is
\* the same as setting it once.
Begin ==
  /\ live < Depth \* There is room for one more nested join.
  /\ live' = live + 1 \* One more drain is running.
  /\ drains' = IF Fault = "boolMarker" THEN 1 ELSE drains + 1 \* The marker counts it (a flag just turns on).
  /\ UNCHANGED bad

\* The scan is initialised (or pulled) while the drains run, or while none do.
\* Under a marker it reads the collection directly. With no marker it routes
\* through the index, which is wrong exactly when a drain is running.
ScanOpens ==
  /\ bad' = (bad \/ (live > 0 /\ drains = 0)) \* The index opened although a drain was running.
  /\ UNCHANGED <<live, drains>>

\* The innermost drain finishes, closes its parent and takes its count down. The
\* "boolMarker" fault clears the flag outright, which also clears the outer
\* drain's.
Finish ==
  /\ live > 0 \* A drain is running.
  /\ live' = live - 1 \* It has ended.
  /\ drains' = IF Fault = "boolMarker" THEN 0 ELSE drains - 1 \* Only its own count goes.
  /\ UNCHANGED bad

\* The innermost drain fails with an error. The guard still takes its count
\* down, because it runs on every way out. The "noGuardOnError" fault clears the
\* marker only on success, so an error leaves it set.
Fail ==
  /\ live > 0 \* A drain is running.
  /\ live' = live - 1 \* It has ended, with an error.
  /\ drains' = IF Fault = "noGuardOnError" THEN drains
               ELSE IF Fault = "boolMarker" THEN 0
               ELSE drains - 1 \* Normally its own count goes, as on success.
  /\ UNCHANGED bad

\* The query is cancelled: every running drain's future is dropped at once, and
\* each drop runs its guard. The "noGuardOnCancel" fault clears the marker only
\* by running to the end, so a dropped future leaves its count behind.
Cancel ==
  /\ live > 0 \* Something is running to cancel.
  /\ live' = 0 \* Every drain is gone.
  /\ drains' = IF Fault = "noGuardOnCancel" THEN drains
               ELSE IF Fault = "boolMarker" THEN 0
               ELSE drains - live \* Each dropped drain takes its own count down.
  /\ UNCHANGED bad

Next == Begin \/ ScanOpens \/ Finish \/ Fail \/ Cancel

Spec == Init /\ [][Next]_vars

\* PROMISE: the scan never opens the index while a drain is running. Its marker
\* stays set for as long as any drain is, including when an inner drain ends
\* inside an outer one.
NoRoutedReadDuringDrain == ~bad

\* PROMISE: once every drain has ended, however each one ended, the marker is
\* clear, so the plan reads through the index again.
NoMarkerLeak == live = 0 => drains = 0

\* PROMISE: the marker is exactly the number of drains running. This is the
\* strong form of the two promises above: an inner drain cannot clear an outer
\* count, and an ended drain leaves none behind.
MarkerCountsLiveDrains == drains = live
=============================================================================
