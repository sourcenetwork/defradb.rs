/-!
# GraphOnlySimilarity: graph-only similarity never returns a pending write

The story, in plain words. A vector index answers a similarity query with the
`k` documents nearest a vector. A DISKANN index keeps writes made after
training in a pending set, and a deferred index keeps a backlog; before
training a DISKANN index has no graph, only a staging set holding every
vector. A caller who sets `includePending: false` wants the graph alone.

A page the index cannot fill has two ways to fill up: the DISKANN engine's
exact staging scan and the query's collection scan. Both read the pending
writes, so a graph-only query takes neither. A query the index does not
answer scores every document, so a graph-only query of that shape is refused.
An index without pending writes treats every query as including them.

What must never happen: a graph-only answer holds a pending write; a
graph-only query on an untrained index misses a vector; the option changes
anything on an index without pending writes; or the default stops reading the
pending writes.

Rust anchors: `vector_routing::route`, `keeps_pending_writes` and
`refuse_unrouted_graph_only` in `crates/engine/query/src/planner/vector_routing.rs`;
`VectorIndex::search_counted` in `crates/database/db/src/index/vector/index.rs`;
`DiskAnn::search_where_with_pending` and `DiskAnn::search_graph` in
`crates/database/db/src/index/vector/engine/diskann/`; and the fallbacks in
`crates/engine/query/src/plan/scan.rs` and
`crates/engine/query/src/plan/chunk_similarity/routed.rs`. Lists stand for the
ranked candidates: taking the first `k` is the search's cut.
-/

namespace GraphOnlySimilarity

-- An index: its kind, whether it is trained, and where each document's vector is.
structure Index where
  -- Whether it keeps writes apart from its graph (DISKANN, or deferred).
  keepsPending : Bool
  -- Whether it has a graph yet.
  trained : Bool
  -- Documents linked into the graph.
  graph : List Nat
  -- Documents whose writes are pending.
  pending : List Nat
  -- Documents in the untrained staging set.
  staged : List Nat
  -- Documents the index holds nothing for (a null vector).
  unindexed : List Nat

-- Every document of the collection, in the collection scan's order.
def Index.docs (i : Index) : List Nat :=
  -- All four places, one after another.
  i.graph ++ i.pending ++ i.staged ++ i.unindexed

-- Whether a search reads pending writes: as asked, or always on an index
-- that keeps none (the route's normalization).
def effective (i : Index) (inc : Bool) : Bool :=
  -- Asked for, or nothing to skip.
  inc || !i.keepsPending

-- What the engine searches first.
def engineSource (i : Index) (inc : Bool) : List Nat :=
  -- Trained: the graph, then the pending writes unless skipped; untrained: staging.
  if i.trained then i.graph ++ (if effective i inc then i.pending else []) else i.staged

-- The engine's answer: its first `k`, replaced by the staging scan's first `k`
-- when that is short on a trained index and the search may read pending writes.
def engine (i : Index) (inc : Bool) (k : Nat) : List Nat :=
  -- A short trained answer falls back to the exact scan only when allowed.
  if i.trained && decide (((engineSource i inc).take k).length < k) && effective i inc
  then (i.graph ++ i.pending).take k
  else (engineSource i inc).take k

-- Topping `r` up from the collection scan with documents it does not hold.
def topUp (i : Index) (r : List Nat) (k : Nat) : List Nat :=
  -- What it had, then as many new documents as the page still wants.
  r ++ ((i.docs.filter (fun x => !r.contains x)).take (k - r.length))

-- A routed page: the engine's answer, topped up from the collection when it
-- is short and the search may read pending writes.
def routedAnswer (i : Index) (inc : Bool) (k : Nat) : List Nat :=
  -- The collection scan runs only when allowed.
  if decide ((engine i inc k).length < k) && effective i inc
  then topUp i (engine i inc k) k
  else engine i inc k

-- A query's answer: `none` when it is refused.
def answer (i : Index) (inc routed : Bool) (k : Nat) : Option (List Nat) :=
  -- A graph-only query the index does not answer, where pending writes exist, is refused.
  if !inc && !routed && i.keepsPending then none
  -- Any other unrouted query scores every document exactly.
  else if !routed then some (i.docs.take k)
  -- A routed query goes through the index and its fallbacks.
  else some (routedAnswer i inc k)

-- Promise: on an index that keeps pending writes, a graph-only answer holds no
-- pending document, whatever the page and the query's shape.
theorem graph_only_no_pending (i : Index) (routed : Bool) (k : Nat) (r : List Nat)
    -- The index keeps pending writes.
    (hkeeps : i.keepsPending = true)
    -- A pending document is not also in the graph.
    (hgraph : ∀ x ∈ i.pending, x ∉ i.graph)
    -- Nor in the staging set.
    (hstaged : ∀ x ∈ i.pending, x ∉ i.staged)
    -- The graph-only query answered `r`.
    (h : answer i false routed k = some r) :
    -- Nothing in `r` is pending.
    ∀ x ∈ r, x ∉ i.pending := by
  -- Take a document of the answer that is pending, and find a contradiction.
  intro x hx hp
  -- An unrouted graph-only query was refused, so the query was routed.
  cases routed <;> simp [answer, hkeeps] at h
  -- The answer is the routed one.
  subst h
  -- The search does not read pending writes.
  have heff : effective i false = false := by simp [effective, hkeeps]
  -- So neither fallback ran: the answer is the engine's first cut.
  have hmem : x ∈ (engineSource i false).take k := by
    -- Both fallback conditions are false.
    simp only [routedAnswer, engine, heff] at hx
    -- What is left is the first cut.
    simpa using hx
  -- A member of a cut is a member of the source.
  have hsrc := List.mem_of_mem_take hmem
  -- Look at the source.
  unfold engineSource at hsrc
  -- The pending writes are not in it.
  rw [heff] at hsrc
  -- Trained or not.
  split at hsrc
  -- Trained: the source is the graph, which holds no pending document.
  · simp at hsrc
    exact hgraph x hp hsrc
  -- Untrained: the source is staging, which holds no pending document.
  · exact hstaged x hp hsrc

-- Promise: a routed graph-only query on an untrained index, with a page as wide
-- as the staging set, finds every staged vector.
theorem untrained_finds_all (i : Index) (k : Nat) (r : List Nat)
    -- The index is not trained.
    (huntrained : i.trained = false)
    -- The page covers the staging set.
    (hk : i.staged.length ≤ k)
    -- The routed graph-only query answered `r`.
    (h : answer i false true k = some r) :
    -- Every staged document is in `r`.
    ∀ x ∈ i.staged, x ∈ r := by
  -- Take a staged document.
  intro x hx
  -- The routed answer.
  simp [answer] at h
  -- Name it.
  subst h
  -- The engine's cut is the whole staging set, so it holds the document.
  have hfirst : x ∈ engine i false k := by
    -- Untrained: the engine cuts staging, and the cut keeps all of it.
    simp [engine, engineSource, huntrained, List.take_of_length_le hk, hx]
  -- A top-up only appends.
  unfold routedAnswer
  -- With or without one.
  split
  -- Topped up: the engine's answer is still at the front.
  · simp [topUp, hfirst]
  -- Not topped up: the engine's answer itself.
  · exact hfirst

-- Promise: on an index that keeps no pending writes, a graph-only query and
-- the default query answer the same.
theorem no_pending_set_unchanged (i : Index) (routed : Bool) (k : Nat)
    -- The index keeps no pending writes.
    (hkeeps : i.keepsPending = false) :
    -- Both queries answer alike.
    answer i false routed k = answer i true routed k := by
  -- Nothing is refused and every search reads as the default.
  simp [answer, routedAnswer, engine, engineSource, effective, hkeeps]

-- Promise: on a trained index, a routed default query with a page as wide as
-- the graph and the pending writes holds every pending document.
theorem default_includes_pending (i : Index) (k : Nat) (r : List Nat)
    -- The index is trained.
    (htrained : i.trained = true)
    -- The page covers the graph and the pending writes.
    (hk : i.graph.length + i.pending.length ≤ k)
    -- The routed default query answered `r`.
    (h : answer i true true k = some r) :
    -- Every pending document is in `r`.
    ∀ x ∈ i.pending, x ∈ r := by
  -- Take a pending document.
  intro x hx
  -- The routed answer.
  simp [answer] at h
  -- Name it.
  subst h
  -- The page covers graph and pending together.
  have hlen : (i.graph ++ i.pending).length ≤ k := by simpa using hk
  -- The engine's cut keeps them all.
  have hfirst : x ∈ engine i true k := by
    -- Trained and reading pending writes: the cut is graph then pending, whole.
    simp [engine, engineSource, effective, htrained, List.take_of_length_le hlen, hx]
  -- A top-up only appends.
  unfold routedAnswer
  -- With or without one.
  split
  -- Topped up: the engine's answer is still at the front.
  · simp [topUp, hfirst]
  -- Not topped up: the engine's answer itself.
  · exact hfirst

end GraphOnlySimilarity
