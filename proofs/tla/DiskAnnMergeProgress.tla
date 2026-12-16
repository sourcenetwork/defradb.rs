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

CONSTANTS Vectors, MaxInserts, MaxDeletes, EntryCap, ProgressClause,
          Big, Budget, PatchCost, Threshold

VARIABLES log, linked, dead, known, inserted, owed

vars == <<log, linked, dead, known, inserted, owed>>

Min(a, b) == IF a < b THEN a ELSE b
Max(a, b) == IF a > b THEN a ELSE b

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

Init ==
    /\ log = <<>>
    /\ linked = {}
    /\ dead = {}
    /\ known = {}
    /\ inserted = 0
    /\ owed = 0

Insert(v) ==
    /\ inserted < MaxInserts
    /\ v \notin dead
    /\ log' = Append(log, v)
    /\ known' = known \cup {v}
    /\ inserted' = inserted + 1
    /\ UNCHANGED <<linked, dead, owed>>

\* Deleting a linked vector leaves a tombstone some node has an edge into.
Delete(v) ==
    /\ v \in known \ dead
    /\ dead' = dead \cup {v}
    /\ owed' = IF v \in linked /\ owed < MaxDeletes THEN owed + 1 ELSE owed
    /\ UNCHANGED <<log, linked, known, inserted>>

Merge ==
    /\ log # <<>> \/ owed >= Threshold
    /\ LET patched == IF owed < Threshold THEN 0
                      ELSE IF ProgressClause THEN Max(PatchesFit, 1) ELSE PatchesFit
           all_patched == owed < Threshold \/ patched = owed
           room == IF all_patched THEN Max(Budget - patched * PatchCost, 0) ELSE 0
           first_work == patched = 0
           cut == IF ~all_patched THEN 0
                  ELSE IF ProgressClause /\ first_work /\ Len(Ids) > 0
                       THEN Max(FitsIn(room), 1)
                       ELSE FitsIn(room)
       IN /\ owed' = owed - patched
          /\ linked' = linked \cup ({Ids[i] : i \in 1..cut} \ dead)
          /\ log' = SubSeq(log, Cut(cut) + 1, Len(log))
    /\ UNCHANGED <<dead, known, inserted>>

Next == \/ \E v \in Vectors : Insert(v) \/ Delete(v)
        \/ Merge

Spec == Init /\ [][Next]_vars /\ WF_vars(Merge)

\* Every vector a snapshot has not deleted is in the graph or in the log.
INV_NoLostVector ==
    \A v \in known \ dead : v \in linked \/ v \in Range(log)

INV_LogIsBounded == Len(log) <= MaxInserts

Drains == <>[](log = <<>> /\ owed < Threshold)

====
