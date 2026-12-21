---- MODULE DiskAnnConsolidation ----
\* The story, in plain words.
\*
\* Deleting a vector from a DiskANN index only marks it: the vector's record
\* stays in the graph as a tombstone, and nodes keep their edges into it. A
\* consolidation pass removes tombstones for good. Each node with an edge into
\* a tombstone takes the tombstone's own out-edges in its place (minus any
\* that are tombstones themselves), and when no live node has an edge into a
\* tombstone any more, the tombstones' records are deleted.
\*
\* A merge plans on a snapshot and applies the plan on a write transaction. A
\* plan takes at most PlanCap tombstones, the lowest ids, and names the nodes
\* with an edge into them. The writes that land between the two, a document
\* deleted or a tombstone re-inserted, change the tombstones, so the round
\* begins by checking each planned tombstone is still one: a re-inserted one
\* has left the plan, and a tombstone added since is not in it.
\*
\* A merge may stage only so many bytes in one transaction, so a pass over
\* a large graph takes several rounds. A round patches as many of the nodes
\* the plan names as its budget allows, at least one. It deletes the planned
\* tombstones' records only if it patched every such node; one that ran out
\* of budget commits its patches and leaves the tombstones and their records
\* where they are, with the edges still into them, for the next round, which
\* plans from what is left.
\*
\* Between rounds the graph moves under it. A document deleted meanwhile adds
\* a tombstone. A tombstone re-inserted meanwhile stops being one, which can
\* leave a half-finished pass below the number of tombstones that makes a pass
\* worth running, so nothing resumes it. An insert's merge adds edges, and
\* may add one into a tombstone, which a walk can still reach. Inserts are
\* linked in the same transaction as a consolidation, after it, so they never
\* land between a plan and its round.
\*
\* What this checks, whatever the order of those:
\*   INV_NoDanglingEdge        no record is deleted while an edge into it remains
\*   INV_LiveVectorKeepsRecord a vector that was not deleted keeps its record
\*   INV_TombsHaveRecords      a tombstone is always a record
\* The red configs plant four bugs: DeleteAfterPartial deletes the planned
\* tombstones' records after a round that did not patch every node the plan
\* names; DeleteUnplanned deletes every tombstone's record, including those
\* the plan did not take; SkipRecheck deletes the planned tombstones' records
\* without checking each is still a tombstone; SkipPlannedNodes leaves the planned
\* tombstones out of the nodes to patch, so one re-inserted since keeps an
\* edge into a record the round deletes.
\*
\* Correspondence: `merge_plan` and `consolidate` in
\* crates/database/db/src/index/vector/engine/diskann/merge.rs: `Plan` is
\* `merge_plan` with `MAX_PLAN_DELETED` as PlanCap, a round is one call of
\* `consolidate`, `Budget` the nodes `has_room` lets it patch, and a partial
\* round the one that returns `false` before the tombstone deletes.

EXTENDS Naturals, FiniteSets

\* The model's knobs. `Nodes` are the vectors the graph can hold. `Budget` is
\* how many nodes one round may patch. `PlanCap` is how many tombstones one plan
\* takes. `Threshold` is how many tombstones make a pass worth running. `MaxLinks`
\* bounds how many edges the model adds, so the state space stays finite. The
\* last four are the planted bugs of the red configs; each is FALSE in the
\* green ones.
CONSTANTS Nodes, Budget, PlanCap, Threshold, MaxLinks,
          DeleteAfterPartial, DeleteUnplanned, SkipRecheck, SkipPlannedNodes

\* The state: `rec` the nodes that have a record in the graph; `tomb` the nodes
\* marked deleted in the graph; `udel` the nodes whose document was deleted
\* (the truth a tombstone must follow); `edges` the pairs <<from, to>> of
\* edges; `links` how many edges were added so far; `planOpen` whether a plan
\* was read and its round has not run; `planned` the tombstones that plan took;
\* `planAffected` the nodes that plan found with an edge into them.
VARIABLES rec, tomb, udel, edges, links, planOpen, planned, planAffected

\* All the variables, for the "nothing else changes" steps.
vars == <<rec, tomb, udel, edges, links, planOpen, planned, planAffected>>

\* The start: every node has a record, nothing is deleted, there are no edges
\* and no plan is open.
Init ==
    \* Every node starts with a record in the graph.
    /\ rec = Nodes
    \* No tombstones yet.
    /\ tomb = {}
    \* No document is deleted yet.
    /\ udel = {}
    \* The graph starts with no edges.
    /\ edges = {}
    \* No edge was added yet.
    /\ links = 0
    \* No plan is open.
    /\ planOpen = FALSE
    \* So nothing is planned ...
    /\ planned = {}
    \* ... and no node is named as affected.
    /\ planAffected = {}

\* The nodes with an edge into a tombstone of `S`, the tombstones of `S`
\* themselves included: one re-inserted before the round is live again and
\* its edges into the others are patched like any node's.
AffectedBy(S) ==
    {n \in IF SkipPlannedNodes THEN rec \ S ELSE rec : \E t \in S : <<n, t>> \in edges}

\* An insert's merge links a live node to any record, a tombstone included.
Link(a, b) ==
    \* An insert's merge runs in its own transaction, never between a plan and its round.
    /\ ~planOpen
    \* The model adds only so many edges, to stay finite.
    /\ links < MaxLinks
    \* The node being inserted is live and has a record.
    /\ a \in rec \ tomb
    \* It may link to any record, a tombstone's included.
    /\ b \in rec
    \* A node has no edge to itself.
    /\ a # b
    \* The edge is new.
    /\ <<a, b>> \notin edges
    \* Add the edge ...
    /\ edges' = edges \cup {<<a, b>>}
    \* ... and count it.
    /\ links' = links + 1
    \* Nothing else changes.
    /\ UNCHANGED <<rec, tomb, udel, planOpen, planned, planAffected>>

\* A document is deleted: its node becomes a tombstone and keeps its record
\* and its edges until a consolidation removes them.
Delete(v) ==
    \* Only a live node with a record can be deleted.
    /\ v \in rec \ tomb
    \* The graph marks it a tombstone ...
    /\ tomb' = tomb \cup {v}
    \* ... and the document's deletion is recorded, as the truth to check against.
    /\ udel' = udel \cup {v}
    \* The record and the edges stay.
    /\ UNCHANGED <<rec, edges, links, planOpen, planned, planAffected>>

\* A deleted document is written again: its tombstone stops being one, and the
\* node is live with the record and edges it never lost.
Reinsert(v) ==
    \* Only a tombstone can be re-inserted.
    /\ v \in tomb
    \* The node is live again ...
    /\ tomb' = tomb \ {v}
    \* ... and its document is no longer deleted.
    /\ udel' = udel \ {v}
    \* The record and the edges stay.
    /\ UNCHANGED <<rec, edges, links, planOpen, planned, planAffected>>

\* The plan, on a snapshot: some tombstones, at most PlanCap, and the nodes
\* with an edge into them. The lowest ids are one choice of the subsets.
Plan ==
    \* One plan at a time.
    /\ ~planOpen
    \* A pass runs only when enough tombstones have piled up.
    /\ Cardinality(tomb) >= Threshold
    \* The plan takes some of the tombstones ...
    /\ \E S \in SUBSET tomb :
        \* ... at least one ...
        /\ S # {}
        \* ... and no more than a plan may take ...
        /\ Cardinality(S) <= PlanCap
        \* ... remembers them ...
        /\ planned' = S
        \* ... and the nodes with an edge into them.
        /\ planAffected' = AffectedBy(S)
    \* The plan now waits for its round.
    /\ planOpen' = TRUE
    \* Planning reads only; the graph does not change.
    /\ UNCHANGED <<rec, tomb, udel, edges, links>>

\* The patch of the nodes in `P` against the tombstones in `D`: their edges
\* into `D` replaced by `D`'s live out-edges.
Patched(P, D) ==
    \* The edges a patched node takes over: from it to a live record that a
    \* tombstone it pointed to pointed to, never to itself.
    LET taken == {p \in P \X (rec \ D) :
                    /\ p[1] # p[2]
                    /\ \E t \in D : <<p[1], t>> \in edges /\ <<t, p[2]>> \in edges}
    \* The edges left: every edge except those of a patched node into a
    \* tombstone of `D`, plus the ones taken over.
    IN  {e \in edges : ~(e[1] \in P /\ e[2] \in D)} \cup taken

\* The round, on a write transaction.
Round ==
    \* A plan is waiting for its round.
    /\ planOpen
    \* The tombstones to remove: those planned that are still tombstones (one
    \* re-inserted since is live again and must stay).
    /\ LET D == IF SkipRecheck THEN planned ELSE planned \cap tomb
           \* The nodes that must be patched before `D`'s records can go.
           live == planAffected \ D
       \* The round patches some of them ...
       IN \E P \in SUBSET live :
            \* ... at least one, unless there is none to patch ...
            /\ P # {} \/ live = {}
            \* ... and no more than the budget allows.
            /\ Cardinality(P) <= Budget
            \* The edges after patching `P`.
            /\ LET patched == Patched(P, D)
                   \* The round is complete when every node to patch was patched.
                   complete == (P = live)
                   \* The records the round removes: the planned tombstones, or (the
                   \* planted bug) every tombstone.
                   gone == IF DeleteUnplanned THEN tomb ELSE D
               \* With no tombstone left to remove the round changes nothing.
               IN  IF D = {}
                   THEN UNCHANGED <<rec, tomb, udel, edges>>
                   \* Only a complete round removes records ...
                   ELSE IF complete \/ DeleteAfterPartial
                        THEN /\ rec' = rec \ gone
                             /\ tomb' = tomb \ gone
                             \* ... and with them their edges out.
                             /\ edges' = {e \in patched : e[1] \notin gone}
                             /\ UNCHANGED udel
                        \* A partial round commits its patches and leaves the tombstones.
                        ELSE /\ edges' = patched
                             /\ UNCHANGED <<rec, tomb, udel>>
    \* Whatever happened, the plan is used up.
    /\ planOpen' = FALSE
    /\ planned' = {}
    /\ planAffected' = {}
    \* A round adds no new edge of its own.
    /\ UNCHANGED links

\* Any one step: an insert links, a document is deleted or written again, a
\* plan is read, or a round runs.
Next == \/ \E a, b \in Nodes : Link(a, b)
        \/ \E v \in Nodes : Delete(v) \/ Reinsert(v)
        \/ Plan
        \/ Round

\* The whole behaviour: start at `Init`, then take any number of `Next` steps.
Spec == Init /\ [][Next]_vars

\* Promise: no edge ever points to or from a node without a record. A round
\* that deleted a record while a node still had an edge into it would break it.
INV_NoDanglingEdge ==
    \A e \in edges : e[1] \in rec /\ e[2] \in rec

\* Promise: a vector whose document was not deleted always has its record, so
\* a consolidation never removes a live vector. A re-inserted tombstone that a
\* round removed anyway would break it.
INV_LiveVectorKeepsRecord == Nodes \ udel \subseteq rec

\* Promise: a tombstone always has its record, so nothing marks as deleted a
\* node the graph has already forgotten.
INV_TombsHaveRecords == tomb \subseteq rec

====
