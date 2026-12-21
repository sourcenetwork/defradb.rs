---- MODULE DiskAnnMergeProgress ----
\* The story, in plain words.
\*
\* A DiskANN index keeps the vectors written since its last merge in a
\* pending log, and a background merge links them into the graph. One merge
\* may stage only so many bytes in its transaction, so a backlog too large
\* for one takes many merges, each a round. A round reads the log's first
\* entries (at most EntryCap of them, so the deletes that truncate them stay
\* inside the budget too), names the distinct vectors they insert in order,
\* links as many of the first ones as the budget lets it, and truncates the
\* log up to where the next vector's first entry sits, all in one commit.
\* Entries past the cut, among them the later entries of a vector it linked,
\* stay for the next round.
\*
\* Deleting a vector that is in the graph leaves a tombstone, and the nodes
\* with an edge into it are owed a patch. Consolidating is a pass over every
\* record, so a round does it only once Threshold patches are owed; fewer wait,
\* for more deletes or for a merge that has the budget to spare. A round that
\* consolidates starts by patching them, each at PatchCost, as many as the
\* budget allows, and only a round that patched all of them links vectors with
\* what budget is left. A round that
\* runs out of budget while patching links nothing and truncates nothing: it
\* makes progress by owing fewer patches.
\*
\* The budget is what decides how far a round gets, and it must not decide
\* that a round gets nowhere. A vector that alone costs more than the whole
\* budget, or a patch that does, would be planned again unchanged by every
\* sweep for ever. The progress rule is that the first unit of work in a
\* round, the first patch if it consolidates, else the first vector, is done
\* whatever it costs. With it every round shrinks the log or the patches owed,
\* and a backlog drains once writes and deletes stop.
\*
\* A vector deleted while pending is not linked; the round that reaches its
\* entries truncates them all the same.
\*
\* What this checks:
\*   Drains            once writes and deletes stop, the log empties and the
\*                     patches owed fall under the threshold (under weak
\*                     fairness of a round)
\*   INV_NoLostVector  no live vector is neither linked nor pending
\* The red config turns the progress rule off: a round the budget cannot
\* afford the first unit of does nothing, and Drains fails.
\*
\* Correspondence: `merge_plan`, `merge` and `consolidate` in
\* crates/database/db/src/index/vector/engine/diskann/merge.rs: EntryCap is
\* the plan's entry cap, `Cut` is `MergePlan::through_after`, Budget is the
\* merge's budget and the progress rule is `has_room`'s first clause,
\* `staged == start`. While deletes keep arriving as fast as rounds patch
\* them the log can wait; the property is about once they stop.

EXTENDS Naturals, Sequences, FiniteSets

\* The model's knobs. `Vectors` are the vectors that can be written. `MaxInserts`
\* and `MaxDeletes` bound how many writes and deletes happen, so the state space
\* stays finite. `EntryCap` is how many log entries one round reads. `ProgressClause`
\* is the rule that a round does its first unit of work whatever it costs (FALSE
\* in the red config). `Big` is a vector that alone costs more than the whole
\* budget. `Budget` is the bytes one round may stage, `PatchCost` what patching
\* one node costs, and `Threshold` how many owed patches make a consolidation due.
CONSTANTS Vectors, MaxInserts, MaxDeletes, EntryCap, ProgressClause,
          Big, Budget, PatchCost, Threshold

\* The state: `log` the pending log, one entry per write, oldest first; `linked`
\* the vectors in the graph; `dead` the vectors deleted; `known` every vector
\* ever written; `inserted` how many writes happened; `owed` how many node
\* patches deletes have made due.
VARIABLES log, linked, dead, known, inserted, owed

\* All the variables, for the "nothing else changes" steps.
vars == <<log, linked, dead, known, inserted, owed>>

\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b
\* The larger of two numbers.
Max(a, b) == IF a > b THEN a ELSE b

\* The set of items a sequence holds.
Range(s) == {s[i] : i \in 1..Len(s)}

\* The distinct vectors of a sequence, in the order they first appear.
RECURSIVE Distinct(_, _)
Distinct(s, seen) ==
    IF s = <<>> THEN <<>>
    ELSE IF Head(s) \in seen THEN Distinct(Tail(s), seen)
    ELSE <<Head(s)>> \o Distinct(Tail(s), seen \cup {Head(s)})

\* The log entries a round reads, and the vectors they name.
Read == SubSeq(log, 1, Min(EntryCap, Len(log)))
Ids == Distinct(Read, {})

\* Where entry `i` of the read first names its vector.
FirstAt(v) == CHOOSE i \in 1..Len(Read) : Read[i] = v
                  /\ \A j \in 1..(i - 1) : Read[j] # v

\* How many log entries a round that links c vectors truncates: all it read
\* when it links every vector it named, otherwise those before the first
\* entry of the next vector.
Cut(c) == IF c = Len(Ids) THEN Len(Read) ELSE FirstAt(Ids[c + 1]) - 1

\* What linking a vector costs: Big alone outgrows the budget.
Cost(v) == IF v = Big THEN Budget + 1 ELSE 1

\* What linking the first `k` vectors of the plan costs together.
RECURSIVE SumTo(_)
SumTo(k) == IF k = 0 THEN 0 ELSE SumTo(k - 1) + Cost(Ids[k])

\* The longest prefix of the plan that fits `room`, as `has_room` decides.
FitsIn(room) == CHOOSE k \in 0..Len(Ids) :
                    /\ SumTo(k) <= room
                    /\ (k = Len(Ids) \/ SumTo(k + 1) > room)

\* The longest run of owed patches that fits the budget.
PatchesFit == CHOOSE k \in 0..owed :
                  /\ k * PatchCost <= Budget
                  /\ (k = owed \/ (k + 1) * PatchCost > Budget)

\* The start: an empty log, nothing in the graph, nothing deleted or owed.
Init ==
    \* No writes are pending.
    /\ log = <<>>
    \* The graph holds nothing.
    /\ linked = {}
    \* Nothing is deleted.
    /\ dead = {}
    \* No vector was ever written.
    /\ known = {}
    \* No write was counted.
    /\ inserted = 0
    \* No patch is owed.
    /\ owed = 0

\* A write of vector `v`: one more entry at the end of the pending log.
Insert(v) ==
    \* The model writes only so many times, to stay finite.
    /\ inserted < MaxInserts
    \* A deleted vector is not written again.
    /\ v \notin dead
    \* The entry goes at the end of the log ...
    /\ log' = Append(log, v)
    \* ... and the vector is now known ...
    /\ known' = known \cup {v}
    \* ... and the write is counted.
    /\ inserted' = inserted + 1
    \* Nothing else changes.
    /\ UNCHANGED <<linked, dead, owed>>

\* Deleting a linked vector leaves a tombstone some node has an edge into.
Delete(v) ==
    \* Only a vector that was written and is not yet deleted can be deleted.
    /\ v \in known \ dead
    \* It is now deleted.
    /\ dead' = dead \cup {v}
    \* A vector in the graph leaves one more patch owed (up to the model's bound);
    \* one still pending leaves none, as it was never linked.
    /\ owed' = IF v \in linked /\ owed < MaxDeletes THEN owed + 1 ELSE owed
    \* The log, the graph and the counts do not change.
    /\ UNCHANGED <<log, linked, known, inserted>>

\* One merge round: patch what is owed (when consolidating), link the first
\* pending vectors the budget allows, and truncate the log up to where the
\* next vector's first entry sits, all in one commit.
Merge ==
    \* A round is due when something is pending or enough patches are owed.
    /\ log # <<>> \/ owed >= Threshold
    \* How many owed patches this round does: none below the threshold, else as
    \* many as fit, and at least one under the progress rule.
    /\ LET patched == IF owed < Threshold THEN 0
                      ELSE IF ProgressClause THEN Max(PatchesFit, 1) ELSE PatchesFit
           \* Whether the round patched everything that was owed (or owed nothing yet).
           all_patched == owed < Threshold \/ patched = owed
           \* The budget left for linking: none unless every patch was done.
           room == IF all_patched THEN Max(Budget - patched * PatchCost, 0) ELSE 0
           \* Whether linking would be this round's first unit of work.
           first_work == patched = 0
           \* How many pending vectors the round links: none if patches remain;
           \* the first one whatever it costs under the progress rule; else as
           \* many as fit.
           cut == IF ~all_patched THEN 0
                  ELSE IF ProgressClause /\ first_work /\ Len(Ids) > 0
                       THEN Max(FitsIn(room), 1)
                       ELSE FitsIn(room)
       \* The patches done are no longer owed ...
       IN /\ owed' = owed - patched
          \* ... the linked vectors join the graph (a deleted one is skipped) ...
          /\ linked' = linked \cup ({Ids[i] : i \in 1..cut} \ dead)
          \* ... and the log is cut up to the next vector's first entry.
          /\ log' = SubSeq(log, Cut(cut) + 1, Len(log))
    \* A merge deletes and writes nothing.
    /\ UNCHANGED <<dead, known, inserted>>

\* Any one step: a write, a delete, or a merge round.
Next == \/ \E v \in Vectors : Insert(v) \/ Delete(v)
        \/ Merge

\* The whole behaviour: start at `Init`, take any number of `Next` steps, and
\* never leave a merge possible for ever without running it (weak fairness).
Spec == Init /\ [][Next]_vars /\ WF_vars(Merge)

\* Promise: every vector a snapshot has not deleted is in the graph or in the
\* log, so no write is ever lost between a merge and the next.
INV_NoLostVector ==
    \A v \in known \ dead : v \in linked \/ v \in Range(log)

\* Promise: the log never holds more entries than there were writes. A bound
\* the model needs to stay finite, and a check that no round adds an entry.
INV_LogIsBounded == Len(log) <= MaxInserts

\* Promise: once writes and deletes stop, the log empties and the owed patches
\* fall under the threshold, however large the first vector or patch is.
Drains == <>[](log = <<>> /\ owed < Threshold)

====
