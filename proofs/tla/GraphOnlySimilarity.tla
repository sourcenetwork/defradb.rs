---- MODULE GraphOnlySimilarity ----
\* The story, in plain words.
\*
\* A trained DISKANN vector index has two sources for a similarity query: the
\* vectors already linked into its graph, and the vectors still pending as
\* the next maintenance merge's work. The default query reads both. A caller
\* can ask for graph-only results by setting `includePending: false` on the
\* similarity selector.
\*
\* What must never happen: a graph-only query adds a vector that exists only
\* in the pending set. A vector linked in the graph may also have a newer
\* pending write; graph-only may still return that graph-linked document, but
\* it must not discover pending-only inserts. The default query must still
\* include every pending-only insert.
\*
\* Code it models:
\*   crates/engine/query/src/planner/vector_routing.rs route
\*   crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph
\*   crates/database/db/src/index/vector/engine/diskann/graph.rs pending_candidates
EXTENDS Naturals, FiniteSets, TLC

\* Graph: the vector ids linked into the graph. PendingOnly: ids inserted
\* after training that only the pending set holds. HonorGraphOnly says whether
\* the graph-only query obeys its mode; a RED configuration sets it FALSE.
CONSTANTS Graph, PendingOnly, HonorGraphOnly

\* The two candidate sets are disjoint by definition: pending-only means not
\* already linked.
ASSUME PendingOnly \cap Graph = {}
\* The guard is a yes or no.
ASSUME HonorGraphOnly \in BOOLEAN

\* mode names the query shape just run; result is what it returned.
VARIABLES mode, result

\* Every variable, for stuttering.
vars == <<mode, result>>

\* No query has run.
Init == mode = "none" /\ result = {}

\* The default query reads the graph and the pending set.
Default == mode' = "default" /\ result' = Graph \cup PendingOnly

\* The graph-only query reads the graph. The RED mutant reads the pending set
\* too, which is exactly the bug this model checks against.
GraphOnly == mode' = "graphOnly" /\
             result' = IF HonorGraphOnly THEN Graph ELSE Graph \cup PendingOnly

\* Either query shape may run.
Next == Default \/ GraphOnly

\* Runs start at Init and take Next steps, or stay still.
Spec == Init /\ [][Next]_vars

\* The result is always a set of vector ids.
TypeOK == result \subseteq Graph \cup PendingOnly

\* Promise: a graph-only query returns exactly the linked graph candidates.
INV_GraphOnlyIsGraph == mode = "graphOnly" => result = Graph

\* Promise: a graph-only query never adds a pending-only vector.
INV_GraphOnlyAddsNoPending == mode = "graphOnly" => result \cap PendingOnly = {}

\* Promise: the default query still includes every pending-only vector.
INV_DefaultIncludesPending == mode = "default" => PendingOnly \subseteq result

====
