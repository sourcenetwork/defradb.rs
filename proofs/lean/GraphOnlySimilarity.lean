/-!
# GraphOnlySimilarity: graph-only similarity never returns a pending write

The story, in plain words. A vector index answers a similarity query with the
`k` documents nearest a vector. A DISKANN index keeps writes made after
training in a pending set, and a deferred index keeps a backlog; before
training a DISKANN index has no graph, only a staging set holding the vectors
already applied to it. A caller who sets `includePending: false` wants the
graph alone.

A page the index cannot fill has two ways to fill up: the DISKANN engine's
exact staging scan and the query's collection scan. Both read the pending
writes, so a graph-only search that left pending writes out takes neither.
A synchronous untrained index left nothing out, so its graph-only page is
still topped up from the collection. An untrained deferred index still keeps
its backlog, so its page stays short. A query the index does not answer scores
every document, so a graph-only query of that shape is refused. An index without
pending writes treats every query as including them. An update not merged
yet leaves a document both in the graph and pending; a graph-only answer may
hold it, found by its graph entry. A drain stages an untrained deferred write
and drops its pending entry, and a later update pends that document again
without touching the staged vector, so a document may be both staged and
pending; a graph-only answer may hold it, found by its staging entry.

What must never happen: a graph-only answer holds a document only the pending
set holds; a graph-only query on a synchronous untrained index misses a
document; the option changes anything on an index without pending writes; or
the default stops reading the pending writes.

Rust anchors: `route` and `refuse_unrouted_graph_only` in
`crates/engine/query/src/planner/vector_routing.rs`;
`crates/foundation/schema/src/index.rs`
`keeps_pending_writes`, `VectorAlgorithm`, `VectorIndexDescription`;
`VectorIndex::search_counted` in `crates/database/db/src/index/vector/index.rs`;
`DiskAnn::search_prepared_with_pending` and `DiskAnn::search_graph` in
`crates/database/db/src/index/vector/engine/diskann/`; and the fallbacks in
`crates/engine/query/src/plan/scan.rs` and
`crates/engine/query/src/plan/chunk_similarity/routed.rs`. Lists stand for the
ranked candidates: taking the first `k` is the search's cut.
-/

namespace GraphOnlySimilarity

-- An index: its kind, whether it is trained, and where each document's vector is.
structure Index where
  -- Whether its algorithm keeps a pending set apart from its graph (DISKANN).
  keepsPending : Bool
  -- Whether it has a graph yet.
  trained : Bool
  -- Whether maintenance is deferred, so its backlog remains pending.
  deferred : Bool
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

-- The pending writes of documents the graph does not hold. A pending update
-- of a document still in the graph is one candidate, not two: the search
-- keeps one entry for each document.
def Index.pendingOnly (i : Index) : List Nat :=
  -- Pending, and not in the graph.
  i.pending.filter (fun x => !i.graph.contains x)

-- Whether a search reads pending writes: as asked, or always on an index
-- that keeps none (the route's normalization).
def effective (i : Index) (inc : Bool) : Bool :=
  -- Asked for, or neither pending set nor deferred backlog to skip.
  inc || (!i.keepsPending && !i.deferred)

-- Whether the index keeps pending writes apart from its graph, either in a
-- DISKANN pending set or in a deferred backlog.
def Index.keepsWritesApart (i : Index) : Bool :=
  -- Either kind of pending storage counts.
  i.keepsPending || i.deferred

-- What the engine searches first.
def engineSource (i : Index) (inc : Bool) : List Nat :=
  -- Trained: the graph then pending writes; untrained: staging then a deferred backlog.
  if i.trained
  then i.graph ++ (if effective i inc then i.pendingOnly else [])
  else i.staged ++ (if effective i inc then i.pendingOnly else [])

-- The engine's answer: its first `k`, replaced by the staging scan's first `k`
-- when that is short on a trained index and the search may read pending writes.
def engine (i : Index) (inc : Bool) (k : Nat) : List Nat :=
  -- A short trained answer falls back to the exact scan only when allowed.
  if i.trained && decide (((engineSource i inc).take k).length < k) && effective i inc
  then (i.graph ++ i.pendingOnly).take k
  else (engineSource i inc).take k

-- Whether a search left pending writes out: a graph-only search of an index
-- that keeps them.
def leftOut (i : Index) (inc : Bool) : Bool :=
  -- Skipped a trained pending set or any deferred backlog.
  !effective i inc && (i.deferred || (i.keepsPending && i.trained))

-- Topping `r` up from the collection scan with documents it does not hold.
def topUp (i : Index) (r : List Nat) (k : Nat) : List Nat :=
  -- What it had, then as many new documents as the page still wants.
  r ++ ((i.docs.filter (fun x => !r.contains x)).take (k - r.length))

-- A routed page: the engine's answer, topped up from the collection when it
-- is short and the search left no pending write out.
def routedAnswer (i : Index) (inc : Bool) (k : Nat) : List Nat :=
  -- The collection scan runs only when allowed.
  if decide ((engine i inc k).length < k) && !leftOut i inc
  then topUp i (engine i inc k) k
  else engine i inc k

-- A query's answer: `none` when it is refused.
def answer (i : Index) (inc routed : Bool) (k : Nat) : Option (List Nat) :=
  -- A graph-only query the index does not answer, where pending writes exist, is refused.
  if !inc && !routed && i.keepsWritesApart then none
  -- Any other unrouted query scores every document exactly.
  else if !routed then some (i.docs.take k)
  -- A routed query goes through the index and its fallbacks.
  else some (routedAnswer i inc k)

-- Promise: on an index that keeps pending writes, a graph-only answer holds no
-- document only the pending set holds, whatever the page and the query's
-- shape. A pending update of a document still in the graph may be found by
-- its graph entry, and one still staged by its staging entry.
theorem graph_only_no_pending (i : Index) (routed : Bool) (k : Nat) (r : List Nat)
    -- A synchronous untrained index has nothing pending.
    (huntrained : i.trained = false → i.deferred = false → i.pending = [])
    -- An index with neither pending set nor deferred backlog keeps nothing pending.
    (hnone : i.keepsPending = false → i.deferred = false → i.pending = [])
    -- The graph-only query answered `r`.
    (h : answer i false routed k = some r) :
    -- Every pending document in `r` is in the graph or the staging set too.
    ∀ x ∈ r, x ∈ i.pending → x ∈ i.graph ∨ x ∈ i.staged := by
  -- Take a document of the answer that is pending.
  intro x hx hp
  -- A deferred Pending Write is either refused or searched without its backlog.
  cases hdef : i.deferred
  · -- Without a deferred backlog, a trained DISKANN graph excludes pending writes.
    cases hk : i.keepsPending
    · have hpempty := hnone hk hdef
      rw [hpempty] at hp
      simp at hp
    · cases ht : i.trained
      · have hpempty := huntrained ht hdef
        rw [hpempty] at hp
        simp at hp
      · cases routed <;> simp [answer, Index.keepsWritesApart, hk, hdef] at h
        subst h
        have heff : effective i false = false := by simp [effective, hk]
        have hmem : x ∈ (engineSource i false).take k := by
          simp only [routedAnswer, leftOut, engine, heff, hk, hdef, ht] at hx
          simpa using hx
        have hsrc := List.mem_of_mem_take hmem
        exact Or.inl (by simpa [engineSource, heff, ht] using hsrc)
  · -- With a deferred backlog, the search never reads pending writes.
    cases routed <;> simp [answer, Index.keepsWritesApart, hdef] at h
    subst h
    -- A routed answer reads the graph or staging, never the backlog.
    cases ht : i.trained
    · have hmem : x ∈ (engineSource i false).take k := by
        simp [routedAnswer, leftOut, engine, engineSource, effective, ht, hdef] at hx
        simpa [engineSource, effective, ht, hdef] using hx
      have hsrc := List.mem_of_mem_take hmem
      simp [engineSource, effective, ht, hdef] at hsrc
      exact Or.inr hsrc
    · have hmem : x ∈ (engineSource i false).take k := by
        simp [routedAnswer, leftOut, engine, engineSource, effective, ht, hdef] at hx
        simpa [engineSource, effective, ht, hdef] using hx
      have hsrc := List.mem_of_mem_take hmem
      exact Or.inl (by simpa [engineSource, effective, ht, hdef] using hsrc)

-- Promise: a routed graph-only query on an untrained index without pending
-- writes, with a page as wide as the collection, misses no document: the
-- engine reads the staging set and the collection scan tops the page up.
theorem untrained_no_pending_finds_all (i : Index) (k : Nat) (r : List Nat)
    -- The index is not trained, is synchronous, and keeps no pending writes.
    (huntrained : i.trained = false)
    (hdeferred : i.deferred = false)
    (hgraph : i.graph = [])
    (hpending : i.pending = [])
    -- The page covers the collection.
    (hk : i.docs.length ≤ k)
    -- The routed graph-only query answered `r`.
    (h : answer i false true k = some r) :
    -- Every document is in `r`.
    ∀ x ∈ i.docs, x ∈ r := by
  -- Take a document.
  intro x hx
  -- The routed answer.
  simp [answer] at h
  -- Name it.
  subst h
  -- The collection is the staging set, then the documents without a vector.
  have hdocs : i.docs = i.staged ++ i.unindexed := by simp [Index.docs, hgraph, hpending]
  -- The page covers the staging set.
  have hsl : i.staged.length ≤ k := by
    rw [hdocs] at hk
    simp at hk
    omega
  -- The engine's answer is the whole staging set.
  have heng : engine i false k = i.staged := by
    simpa [engine, engineSource, huntrained, hpending, Index.pendingOnly]
      using List.take_of_length_le hsl
  -- Nothing was left out.
  have hleft : leftOut i false = false := by simp [leftOut, huntrained, hdeferred]
  -- The answer, unfolded.
  simp only [routedAnswer, heng, hleft]
  -- Whether the staging set fills the page.
  by_cases hshort : i.staged.length < k
  -- Short: the collection tops it up.
  · simp only [hshort, decide_true, Bool.not_false, Bool.and_self, if_true, topUp]
    rw [hdocs] at hx ⊢
    -- A staged document is at the front.
    by_cases hs : x ∈ i.staged
    · exact List.mem_append_left _ hs
    -- Any other is one without a vector, which the top-up takes whole.
    · apply List.mem_append_right
      have hu : x ∈ i.unindexed := by
        simpa [hs] using hx
      have hlen : ((i.staged ++ i.unindexed).filter (fun y => !i.staged.contains y)).length
          ≤ k - i.staged.length := by
        have hstaged : (i.staged.filter (fun y => !i.staged.contains y)) = [] := by
          simp [List.filter_eq_nil_iff]
        rw [List.filter_append, hstaged, List.nil_append]
        have := List.length_filter_le (fun y => !i.staged.contains y) i.unindexed
        rw [hdocs] at hk
        simp at hk
        omega
      rw [List.take_of_length_le hlen]
      simp [hu, hs]
  -- Full: the staging set is the whole collection.
  · simp only [hshort, decide_false, Bool.false_and, if_false]
    rw [hdocs] at hx hk
    simp at hk
    have hnone : i.unindexed = [] := by
      apply List.eq_nil_of_length_eq_zero
      omega
    simpa [hnone] using hx

-- Promise: on an index that keeps no pending writes, a graph-only query and
-- the default query answer the same.
theorem no_pending_set_unchanged (i : Index) (routed : Bool) (k : Nat)
    -- The index keeps no pending writes and has no deferred backlog.
    (hkeeps : i.keepsPending = false)
    (hdeferred : i.deferred = false) :
    -- Both queries answer alike.
    answer i false routed k = answer i true routed k := by
  -- Nothing is refused and every search reads as the default.
  simp [answer, Index.keepsWritesApart, routedAnswer, leftOut, engine, engineSource,
    effective, hkeeps, hdeferred]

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
  -- The page covers the graph and the pending writes it does not hold.
  have hlen : (i.graph ++ i.pendingOnly).length ≤ k := by
    have := List.length_filter_le (fun y => !i.graph.contains y) i.pending
    simp only [List.length_append, Index.pendingOnly]
    omega
  -- A pending document is a candidate: by its graph entry, or as pending only.
  have hin : x ∈ i.graph ++ i.pendingOnly := by
    by_cases hg : x ∈ i.graph
    · exact List.mem_append_left _ hg
    · exact List.mem_append_right _ (by simp [Index.pendingOnly, hx, hg])
  -- The engine's cut keeps them all.
  have hfirst : x ∈ engine i true k := by
    -- Trained and reading pending writes: the cut is every candidate, whole.
    simp [engine, engineSource, effective, htrained, List.take_of_length_le hlen, hin]
  -- A top-up only appends.
  unfold routedAnswer
  -- With or without one.
  split
  -- Topped up: the engine's answer is still at the front.
  · simp [topUp, hfirst]
  -- Not topped up: the engine's answer itself.
  · exact hfirst

-- The overlap counts once: with `a` in the graph and pending too, a default
-- page of three is short after `a` and `b` and is topped up with `c`.
example :
    answer ⟨true, true, false, [1, 2], [1], [], [3]⟩ true true 3 = some [1, 2, 3] := by
  decide

end GraphOnlySimilarity
