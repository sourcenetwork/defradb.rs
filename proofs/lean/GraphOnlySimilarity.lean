/-!
# GraphOnlySimilarity: graph-only similarity never discovers pending-only writes

The story, in plain words. A trained DISKANN index keeps graph-linked vector
ids and a pending set of ids not linked yet. A default similarity query reads
both. A graph-only query reads only the graph, because the caller set
`includePending: false`.

What must never happen: a graph-only query returns an id that exists only in
the pending set. A graph-linked id may also have a pending update, so the law
is about discovery: graph-only results are drawn from the graph list, never
from the pending list.

Rust anchors: `routes::VectorRoute.include_pending`,
`DiskAnn::search_graph`, and `DiskAnn::pending_candidates` in
`crates/engine/query/src/planner/vector_routing.rs` and
`crates/database/db/src/index/vector/engine/diskann/graph.rs`.
-/

namespace GraphOnlySimilarity

-- A query result: graph candidates, or graph followed by pending candidates.
def search (includePending : Bool) (graph pending : List Nat) : List Nat :=
  -- The default reads both; graph-only reads only the graph.
  if includePending then graph ++ pending else graph

-- Promise: a graph-only search returns exactly the graph candidates.
theorem graph_only_returns_graph (graph pending : List Nat) :
    -- The graph-only result.
    search false graph pending = graph := by
  -- The boolean branch chooses the graph list.
  rfl

-- Promise: every graph-only result came from the graph candidate list.
theorem graph_only_member_is_graph (graph pending : List Nat) (id : Nat)
    -- The id is in the graph-only result.
    (h : id ∈ search false graph pending) :
    -- It must therefore be a graph candidate.
    id ∈ graph := by
  -- Rewrite the graph-only search to its graph branch and use the hypothesis.
  simpa [search] using h

-- Promise: the default search keeps every pending candidate.
theorem default_includes_pending (graph pending : List Nat) (id : Nat)
    -- The id is pending.
    (h : id ∈ pending) :
    -- The default result contains it.
    id ∈ search true graph pending := by
  -- The default result is graph appended with pending.
  simp [search, h]

-- Promise: a pending-only id is absent from a graph-only result.
theorem graph_only_excludes_pending_only (graph pending : List Nat) (id : Nat)
    -- The id is pending.
    (_hpending : id ∈ pending)
    -- It has no graph candidate.
    (hgraph : id ∉ graph) :
    -- Graph-only must not return it.
    id ∉ search false graph pending := by
  -- Rewrite to the graph branch; the graph hypothesis refutes membership.
  simpa [search] using hgraph

end GraphOnlySimilarity
