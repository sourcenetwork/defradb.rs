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

CONSTANTS Nodes, Budget, PlanCap, Threshold, MaxLinks,
          DeleteAfterPartial, DeleteUnplanned, SkipRecheck, SkipPlannedNodes

VARIABLES rec, tomb, udel, edges, links, planOpen, planned, planAffected

vars == <<rec, tomb, udel, edges, links, planOpen, planned, planAffected>>

Init ==
    /\ rec = Nodes
    /\ tomb = {}
    /\ udel = {}
    /\ edges = {}
    /\ links = 0
    /\ planOpen = FALSE
    /\ planned = {}
    /\ planAffected = {}

\* The nodes with an edge into a tombstone of `S`, the tombstones of `S`
\* themselves included: one re-inserted before the round is live again and
\* its edges into the others are patched like any node's.
AffectedBy(S) ==
    {n \in IF SkipPlannedNodes THEN rec \ S ELSE rec : \E t \in S : <<n, t>> \in edges}

\* An insert's merge links a live node to any record, a tombstone included.
Link(a, b) ==
    /\ ~planOpen
    /\ links < MaxLinks
    /\ a \in rec \ tomb
    /\ b \in rec
    /\ a # b
    /\ <<a, b>> \notin edges
    /\ edges' = edges \cup {<<a, b>>}
    /\ links' = links + 1
    /\ UNCHANGED <<rec, tomb, udel, planOpen, planned, planAffected>>

Delete(v) ==
    /\ v \in rec \ tomb
    /\ tomb' = tomb \cup {v}
    /\ udel' = udel \cup {v}
    /\ UNCHANGED <<rec, edges, links, planOpen, planned, planAffected>>

Reinsert(v) ==
    /\ v \in tomb
    /\ tomb' = tomb \ {v}
    /\ udel' = udel \ {v}
    /\ UNCHANGED <<rec, edges, links, planOpen, planned, planAffected>>

\* The plan, on a snapshot: some tombstones, at most PlanCap, and the nodes
\* with an edge into them. The lowest ids are one choice of the subsets.
Plan ==
    /\ ~planOpen
    /\ Cardinality(tomb) >= Threshold
    /\ \E S \in SUBSET tomb :
        /\ S # {}
        /\ Cardinality(S) <= PlanCap
        /\ planned' = S
        /\ planAffected' = AffectedBy(S)
    /\ planOpen' = TRUE
    /\ UNCHANGED <<rec, tomb, udel, edges, links>>

\* The patch of the nodes in `P` against the tombstones in `D`: their edges
\* into `D` replaced by `D`'s live out-edges.
Patched(P, D) ==
    LET taken == {p \in P \X (rec \ D) :
                    /\ p[1] # p[2]
                    /\ \E t \in D : <<p[1], t>> \in edges /\ <<t, p[2]>> \in edges}
    IN  {e \in edges : ~(e[1] \in P /\ e[2] \in D)} \cup taken

\* The round, on a write transaction.
Round ==
    /\ planOpen
    /\ LET D == IF SkipRecheck THEN planned ELSE planned \cap tomb
           live == planAffected \ D
       IN \E P \in SUBSET live :
            /\ P # {} \/ live = {}
            /\ Cardinality(P) <= Budget
            /\ LET patched == Patched(P, D)
                   complete == (P = live)
                   gone == IF DeleteUnplanned THEN tomb ELSE D
               IN  IF D = {}
                   THEN UNCHANGED <<rec, tomb, udel, edges>>
                   ELSE IF complete \/ DeleteAfterPartial
                        THEN /\ rec' = rec \ gone
                             /\ tomb' = tomb \ gone
                             /\ edges' = {e \in patched : e[1] \notin gone}
                             /\ UNCHANGED udel
                        ELSE /\ edges' = patched
                             /\ UNCHANGED <<rec, tomb, udel>>
    /\ planOpen' = FALSE
    /\ planned' = {}
    /\ planAffected' = {}
    /\ UNCHANGED links

Next == \/ \E a, b \in Nodes : Link(a, b)
        \/ \E v \in Nodes : Delete(v) \/ Reinsert(v)
        \/ Plan
        \/ Round

Spec == Init /\ [][Next]_vars

INV_NoDanglingEdge ==
    \A e \in edges : e[1] \in rec /\ e[2] \in rec

INV_LiveVectorKeepsRecord == Nodes \ udel \subseteq rec

INV_TombsHaveRecords == tomb \subseteq rec

====
