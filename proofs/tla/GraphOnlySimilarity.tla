---- MODULE GraphOnlySimilarity ----
\* The story, in plain words.
\*
\* A vector index answers a similarity query with the k documents nearest to
\* a vector. Some indexes keep recent writes apart from their graph until
\* maintenance links them in: a DISKANN index keeps a pending set once it is
\* trained, and a deferred index keeps a backlog. A caller can ask for the
\* graph alone by setting `includePending: false`; the default reads both.
\*
\* A query can come up short of k, and the code then has two ways to fill the
\* page: the DISKANN engine's exact staging scan, and the query's collection
\* scan, which also finds documents the index never held (a null vector). Both
\* read the pending writes, so a graph-only search that left pending writes
\* out must take neither. A query the index does not answer (no limit, a
\* filter, ...) scores every document exactly, which reads the pending writes
\* too, so a graph-only query of that shape is refused. Before training a
\* synchronous DISKANN index has no graph and nothing pending: every vector is
\* in the staging set, which a graph-only query reads, and since the search
\* left nothing out the collection scan still tops the page up. A deferred
\* index keeps its backlog before training too, so its graph-only page reads
\* the staging set and stays short. An update not merged
\* yet leaves a document both in the graph and pending; a graph-only search
\* finds it by its graph entry. A drain stages an untrained deferred write and
\* drops its pending entry, and a later update pends that document again
\* without touching the staged vector: a document may be both staged and
\* pending, and a graph-only search finds it by its staging entry. An index
\* that keeps no pending writes has nothing to skip, so there the option must
\* change nothing, the collection scan included.
\*
\* What must never happen: a graph-only query returns a document only the
\* pending set holds; a graph-only query on an untrained index misses a
\* document or ranks from anything but the staging set; and on an index
\* without pending writes, either query misses a document a full page covers.
\*
\* Code it models:
\*   crates/engine/query/src/planner/vector_routing.rs route,
\*     refuse_unrouted_graph_only
\*   crates/foundation/schema/src/index.rs keeps_pending_writes (VectorAlgorithm,
\*     VectorIndexDescription)
\*   crates/database/db/src/index/vector/index.rs search_counted
\*   crates/database/db/src/index/vector/engine/diskann/mod.rs search_prepared_with_pending
\*   crates/database/db/src/index/vector/engine/diskann/graph.rs search_graph
\*   crates/engine/query/src/plan/scan.rs open_vector_stream, open_vector_fallback_scan, init
\*   crates/engine/query/src/plan/chunk_similarity/routed.rs ChunkSimilarityScanNode::init
EXTENDS Naturals, FiniteSets, TLC

\* Docs: the documents. MaxK: the widest page a query asks for.
\* Each guard below is TRUE in the code; a RED configuration sets one FALSE.
\*   SkipPending: a graph-only search leaves the pending set and backlog out.
\*   NoStagingFallback: a short graph-only search does not run the staging scan.
\*   NoCollectionFallback: a short page whose search left pending writes out
\*     does not read the collection.
\*   UntrainedReadsStaging: an untrained graph-only search reads the staging set.
\*   DeferredLeftOut: a deferred index's backlog counts as pending even before
\*     its DISKANN engine is trained.
\*   RefuseUnrouted: a graph-only query the index does not answer is refused.
\*   NormalizeNoPending: on an index without pending writes the route counts
\*     the query as including them, so nothing changes there.
CONSTANTS Docs, MaxK,
          SkipPending, NoStagingFallback, NoCollectionFallback,
          UntrainedReadsStaging, DeferredLeftOut, RefuseUnrouted,
          NormalizeNoPending

\* Every guard is a yes or no.
ASSUME {SkipPending, NoStagingFallback, NoCollectionFallback,
        UntrainedReadsStaging, DeferredLeftOut, RefuseUnrouted,
        NormalizeNoPending} \subseteq BOOLEAN
\* A page asks for at least one document.
ASSUME MaxK \in Nat \ {0}

\* keepsPending: whether the index kind keeps writes apart from its graph.
\* trained: whether the index has a graph yet.
\* deferred: whether maintenance is deferred, so the backlog stays pending
\*   before a DISKANN engine is trained.
\* graph, pending, staged, unindexed: where each document's vector is: linked
\*   into the graph, kept pending, in the untrained staging set, or nowhere.
\* mode: the query just run ("none" before one), with include and routed
\*   saying how it was asked and whether the index answered its shape; k is
\*   its page; refused says whether it was refused, and result is what it
\*   returned otherwise.
VARIABLES keepsPending, trained, deferred, graph, pending, staged, unindexed,
          mode, include, routed, k, refused, result

\* Every variable, for stuttering.
vars == <<keepsPending, trained, deferred, graph, pending, staged, unindexed,
          mode, include, routed, k, refused, result>>

\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b

\* Every subset of `source` as full as `want` allows: which members a ranking
\* picks is not what this model is about, so any of them may.
Pick(source, want) ==
  \* The subsets of the source holding min(want, |source|) members.
  {r \in SUBSET source : Cardinality(r) = Min(want, Cardinality(source))}

\* The documents' places: each document is in one, except that an update not
\* merged yet keeps a document both in the graph and pending, and a staged
\* vector outlives an update that pends the document again; an untrained
\* index has only a staging set, a trained one none, and an index that keeps
\* no pending writes never has any.
Placed ==
  \* Every document has a place.
  /\ graph \cup pending \cup staged \cup unindexed = Docs
  \* No document has two places, but the graph and pending may share one, and
  \* so may staging and pending.
  /\ graph \cap staged = {} /\ graph \cap unindexed = {}
  /\ pending \cap unindexed = {} /\ staged \cap unindexed = {}
  \* A trained index has no staging set left.
  /\ trained => staged = {}
  \* An untrained index has no graph. A deferred one may still hold a backlog.
  /\ ~trained => graph = {}
  \* A synchronous untrained index writes only to staging, not a pending set.
  /\ ~trained /\ ~deferred => pending = {}
  \* A deferred backlog is pending writes too.
  /\ deferred => keepsPending
  \* An index without pending writes keeps none.
  /\ ~keepsPending => pending = {}

\* Any index state may be the one queried; no query has run.
Init ==
  \* The index kind, either way.
  /\ keepsPending \in BOOLEAN
  \* Trained or not.
  /\ trained \in BOOLEAN
  \* Whether maintenance is deferred.
  /\ deferred \in BOOLEAN
  \* Any placement of the documents...
  /\ graph \in SUBSET Docs
  /\ pending \in SUBSET Docs
  /\ staged \in SUBSET Docs
  /\ unindexed \in SUBSET Docs
  \* ...that is a consistent one.
  /\ Placed
  \* Nothing asked yet.
  /\ mode = "none" /\ include = TRUE /\ routed = TRUE /\ k = 1
  /\ refused = FALSE /\ result = {}

\* Whether the search reads pending writes: as asked, or always on an index
\* without any (the route's normalization).
Effective(inc) == inc \/ (NormalizeNoPending /\ ~keepsPending)

\* What the engine searches before any fallback.
EngineSource(inc) ==
  \* Untrained: the staging set, plus a deferred backlog when included.
  IF ~trained
  THEN (IF Effective(inc) \/ UntrainedReadsStaging THEN staged ELSE {}) \cup
       (IF Effective(inc) THEN pending ELSE {})
  \* Trained: the graph, and the pending writes unless they are skipped.
  ELSE graph \cup (IF Effective(inc) \/ ~SkipPending THEN pending ELSE {})

\* The engine's answers for a page of `want`: its source's best, then, when
\* that is short on a trained index, the exact staging scan of every indexed
\* vector if the query may read pending writes.
EngineAnswers(inc, want) ==
  \* The engine's first pick.
  LET first == Pick(EngineSource(inc), want) IN
  \* A short pick is replaced by the staging scan's, when allowed.
  {IF trained /\ Cardinality(r) < want /\ (Effective(inc) \/ ~NoStagingFallback)
   THEN CHOOSE s \in Pick(graph \cup pending, want) : TRUE
   ELSE r : r \in first}

\* Whether the search left pending writes out: a graph-only search of a trained
\* index with a pending set, or of any index with a deferred backlog (the RED
\* forgets an untrained deferred index's backlog).
LeftOut(inc) == ~Effective(inc) /\ keepsPending /\
  (trained \/ (deferred /\ DeferredLeftOut))

\* A routed page: the engine's answer, then, when it is short, documents from
\* the collection scan if the search left no pending write out.
RoutedAnswers(inc, want) ==
  \* A short answer is topped up from the rest of the collection, when allowed.
  {IF Cardinality(r) < want /\ (~LeftOut(inc) \/ ~NoCollectionFallback)
   THEN r \cup (CHOOSE s \in Pick(Docs \ r, want - Cardinality(r)) : TRUE)
   ELSE r : r \in EngineAnswers(inc, want)}

\* A query: graph-only or not, answered by the index or not, some page.
Query ==
  \* Any way of asking, any shape, any page.
  \E inc \in BOOLEAN, rt \in BOOLEAN, want \in 1..MaxK :
    \* Record how it was asked.
    /\ mode' = IF inc THEN "default" ELSE "graphOnly"
    /\ include' = inc
    /\ routed' = rt
    /\ k' = want
    \* A graph-only query the index does not answer, on an index that keeps
    \* pending writes, is refused.
    /\ refused' = (~inc /\ ~rt /\ keepsPending /\ RefuseUnrouted)
    /\ IF refused'
       THEN result' = {}
       \* Any other unrouted query scores every document exactly.
       ELSE IF ~rt
            THEN result' \in Pick(Docs, want)
            \* A routed query goes through the index and its fallbacks.
            ELSE result' \in RoutedAnswers(inc, want)
    \* Queries change no document.
    /\ UNCHANGED <<keepsPending, trained, deferred, graph, pending, staged, unindexed>>

\* Queries run one after another on the same index state.
Next == Query

\* Runs start at Init and take Next steps, or stay still.
Spec == Init /\ [][Next]_vars

\* The result is a set of documents, and a refused query returns none.
TypeOK == result \subseteq Docs /\ (refused => result = {})

\* Promise: a graph-only query never returns a document only the pending set
\* holds.
INV_GraphOnlyAddsNoPending ==
  \* Whatever it returned holds no document that is pending and in neither the
  \* graph nor the staging set.
  mode = "graphOnly" => result \cap (pending \ (graph \cup staged)) = {}

\* Promise: a graph-only query on a synchronous untrained index misses no
\* document a full page covers, as the default does.
INV_UntrainedFindsAll ==
  \* A full routed graph-only page on an untrained synchronous index holds
  \* every document.
  (mode = "graphOnly" /\ routed /\ ~trained /\ ~deferred /\
   k >= Cardinality(Docs))
    => result = Docs

\* Promise: a graph-only page on an untrained index ranks from the staging set
\* first, as the default does, before the collection tops it up.
INV_UntrainedRanksStaging ==
  \* As many staged documents as the page and the staging set allow.
  (mode = "graphOnly" /\ routed /\ ~trained)
    => Cardinality(result \cap staged) >= Min(k, Cardinality(staged))

\* Promise: on an index without pending writes, a page as wide as the
\* collection returns every document, graph-only or not, routed or not.
INV_NoPendingSetUnchanged ==
  \* A full page returns the whole collection.
  (mode # "none" /\ ~keepsPending /\ k >= Cardinality(Docs)) => result = Docs

\* Promise: the route normalizes a graph-only query on an index without
\* pending writes to the default. The engine's own answer keeps the returned
\* rows the same either way, so this guard is checked in its own right.
INV_NoPendingSetNormalized ==
  \* A routed graph-only query on such an index searches with pending included.
  (mode = "graphOnly" /\ routed /\ ~keepsPending) => Effective(include)

\* Promise: the default query still reads the pending writes.
INV_DefaultIncludesPending ==
  \* A full default page holds every pending document.
  (mode = "default" /\ k >= Cardinality(Docs)) => pending \subseteq result

====
