/-!
# DiskAnnRerank: re-ranking one candidate pool behind a pending backlog

The story, in plain words. A DiskANN search walks the graph, then scans
the pending log of writes not yet merged into the graph, and appends the
pending candidates to the graph's candidate list. The whole pool is sorted
by coarse product-quantization code distance. The search then reads full
vectors in that code order, skipping a document it already saw in this
search, a document the query filter refuses, or a deleted document, and
keeps the first `depth` live admitted results.

When the pending scan added any candidate (`candidates.len() > walked`),
`depth` is `2 * LSearch`; otherwise the graph was the only source and
`depth` is `LSearch`. A merged index therefore pays nothing extra.

If fewer than `k` results survive, the search falls back to an exact scan of
every live admitted node. Otherwise it sorts the collected results by full
vector distance and returns the best `k`.

What must never happen:
* the same document is ranked twice when its graph entry and pending entry
  both appear in the pool (`rerank_ids_nodup`);
* a refused or deleted candidate takes a result slot
  (`rerank_keeps_only_live_admitted`);
* the re-rank collects more than `depth` results (`rerank_within_depth`);
* a pending backlog fails to double the depth, or a merged index pays the
  doubled depth (`depth_behind_backlog`, `merged_pays_none`);
* a shallow depth (`LSearch`) misses a true neighbour that `2 * LSearch`
  finds (`shallow_depth_misses_a_pending_neighbour`).

The concurrent candidate-list construction and depth choice are modeled by
`proofs/tla/DiskAnnRerank.tla` (`INV_DeepBehindBacklog`,
`INV_MergedPaysNone`, `INV_RankedEachIdOnce`, `INV_RankedLiveAdmitted`,
`INV_RankedCount`); this file proves the per-search list and depth laws.

Rust anchors: `DiskAnn::search_graph` and `DiskAnn::pending_candidates`
(`crates/database/db/src/index/vector/engine/diskann/graph.rs`).
-/

namespace DiskAnnRerank

-- One candidate in the code-sorted pool: the document it names, its coarse
-- code distance, and its full-vector distance.
structure Entry where
  -- The document id.
  id : Nat
  -- The coarse product-quantization distance used to sort the pool.
  code : Nat
  -- The full-vector distance used to rank the re-ranked results.
  full : Nat
deriving DecidableEq, Repr

-- The number of full vectors a search re-ranks: twice `LSearch` when the
-- pending scan appended a candidate, `LSearch` otherwise. (Rust:
-- `let depth = if candidates.len() > walked { l.saturating_mul(2) } else { l };`.)
def depthFor (l : Nat) (pendingAdded : Bool) : Nat :=
  -- A pending scan doubles the depth; a merged search keeps `l`.
  if pendingAdded then l * 2 else l

-- Promise: a search behind a pending backlog re-ranks `2 * LSearch` results.
theorem depth_behind_backlog (l : Nat) : depthFor l true = l * 2 := by
  -- Evaluate the pending branch.
  simp [depthFor]

-- Promise: a merged search (nothing pending) re-ranks only `LSearch` results.
theorem merged_pays_none (l : Nat) : depthFor l false = l := by
  -- Evaluate the merged branch.
  simp [depthFor]

-- The re-rank loop's running state: collected live admitted results, in code
-- order, and every document id the search has already seen.
structure Scan where
  -- Results pushed by the loop, in pool order.
  ranked : List Entry
  -- Ids inserted into the shared `seen` set.
  seen : List Nat
deriving DecidableEq, Repr

-- One step of the re-rank loop over candidate `e`. (Rust: the body of
-- `for candidate in candidates` in `search_graph`.)
def keep
    (live admitted : Nat → Bool)
    (depth : Nat)
    (e : Entry)
    (s : Scan)
    : Scan :=
  -- Stop as soon as `depth` live admitted results are held.
  if depth ≤ s.ranked.length then s
  -- A document already seen (for example its graph and pending entries) is skipped.
  else if s.seen.contains e.id then s
  -- Record the id in `seen`; keep the entry only when live and admitted.
  else if live e.id && admitted e.id then
    { ranked := s.ranked ++ [e], seen := e.id :: s.seen }
  -- A refused or deleted candidate records its id but takes no result slot.
  else
    { ranked := s.ranked, seen := e.id :: s.seen }

-- The whole re-rank: scan the code-sorted pool from left to right.
def rerank
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : Scan :=
  -- Fold the loop step over the pool, starting empty.
  es.foldl (fun s e => keep live admitted depth e s) { ranked := [], seen := [] }

-- The invariants the loop keeps at every step: at most `depth` results,
-- every result is live and admitted, result ids are distinct, and every
-- ranked id is also in `seen`.
def ScanInvariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    (s : Scan)
    : Prop :=
  -- At most `depth` results are kept.
  s.ranked.length ≤ depth
  ∧ -- Every ranked result is live and admitted.
    (∀ e ∈ s.ranked, live e.id = true ∧ admitted e.id = true)
  ∧ -- No document id is ranked twice.
    (s.ranked.map Entry.id).Nodup
  ∧ -- Every ranked id is remembered in `seen`.
    (∀ id ∈ s.ranked.map Entry.id, id ∈ s.seen)

-- Promise: the empty state satisfies the scan invariants.
theorem empty_invariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    : ScanInvariant live admitted depth { ranked := [], seen := [] } := by
  -- All four parts hold for empty lists.
  simp [ScanInvariant]

-- If a list has no duplicate ids and a new id is absent, appending its entry
-- keeps the ids distinct.
theorem nodup_map_append
    (ranked : List Entry)
    (e : Entry)
    (hnd : (ranked.map Entry.id).Nodup)
    (hnot : e.id ∉ ranked.map Entry.id)
    : ((ranked ++ [e]).map Entry.id).Nodup := by
  -- Rewrite the mapped append and use the pairwise append rule.
  rw [List.map_append, List.map_singleton]
  change List.Pairwise (fun a b : Nat => a ≠ b)
    ((ranked.map Entry.id) ++ [e.id])
  rw [List.pairwise_append]
  refine ⟨hnd, by simp, ?_⟩
  intro a ha b hb
  -- The appended list holds only `e.id`; `a` cannot equal it.
  simp only [List.mem_singleton] at hb
  subst hb
  intro he
  subst he
  exact hnot ha

-- Promise: one loop step preserves every scan invariant.
theorem keep_invariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    (e : Entry)
    (s : Scan)
    (hs : ScanInvariant live admitted depth s)
    : ScanInvariant live admitted depth (keep live admitted depth e s) := by
  -- Unfold the step and split on the depth, seen, and liveness guards.
  unfold keep
  by_cases hfull : depth ≤ s.ranked.length
  · -- Depth reached: the state is unchanged.
    rw [if_pos hfull]
    exact hs
  · rw [if_neg hfull]
    by_cases hseen : s.seen.contains e.id = true
    · -- Already seen: the state is unchanged.
      rw [if_pos hseen]
      exact hs
    · rw [if_neg hseen]
      by_cases hlive : (live e.id && admitted e.id) = true
      · -- Live and admitted: append it to `ranked` and remember its id.
        rw [if_pos hlive]
        rcases hs with ⟨hlen, hliveAll, hnd, seenAll⟩
        refine ⟨?_, ?_, ?_, ?_⟩
        · -- The new result fits under `depth` because the depth guard did not fire.
          simp only [List.length_append, List.length_singleton]
          omega
        · -- Existing results stay live and admitted; the appended entry is too.
          intro x hx
          rcases List.mem_append.mp hx with hx | hx
          · exact hliveAll x hx
          · simp at hx
            subst hx
            simpa using hlive
        · -- Distinct ids: the new id was not in `seen`, hence not in `ranked`.
          apply nodup_map_append s.ranked e hnd
          intro hmem
          exact hseen (List.contains_iff_mem.mpr (seenAll e.id hmem))
        · -- Every ranked id, old or new, is in the new `seen`.
          intro id hid
          simp only [List.map_append, List.map_singleton, List.mem_append, List.mem_singleton] at hid
          rcases hid with hid | hid
          · exact List.mem_cons_of_mem e.id (seenAll id hid)
          · exact List.mem_cons.mpr (Or.inl hid)
      · -- Refused/deleted: keep `ranked`, remember the id in `seen`.
        rw [if_neg hlive]
        rcases hs with ⟨hlen, hliveAll, hnd, seenAll⟩
        refine ⟨hlen, hliveAll, hnd, ?_⟩
        intro id hid
        exact List.mem_cons_of_mem e.id (seenAll id hid)

-- Promise: a fold of loop steps from an invariant state keeps the invariants.
theorem foldl_keep_invariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    : ∀ (es : List Entry) (s : Scan),
      ScanInvariant live admitted depth s →
      ScanInvariant live admitted depth
        (es.foldl (fun s e => keep live admitted depth e s) s)
  | [], _, hs => hs
  | e :: es, s, hs => by
    -- One step preserves the invariant; induct on the rest.
    exact foldl_keep_invariant live admitted depth es
      (keep live admitted depth e s) (keep_invariant live admitted depth e s hs)

-- Promise: the re-rank loop keeps all scan invariants for any pool.
theorem rerank_invariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : ScanInvariant live admitted depth (rerank live admitted depth es) := by
  -- Start from the empty invariant and fold over the pool.
  exact foldl_keep_invariant live admitted depth es _
    (empty_invariant live admitted depth)

-- Promise: the re-rank never returns more than `depth` results.
theorem rerank_within_depth
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : (rerank live admitted depth es).ranked.length ≤ depth :=
  -- First component of the loop invariant.
  (rerank_invariant live admitted depth es).1

-- Promise: every result the re-rank returns is live and admitted.
theorem rerank_keeps_only_live_admitted
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : ∀ e ∈ (rerank live admitted depth es).ranked,
        live e.id = true ∧ admitted e.id = true :=
  -- Second component of the loop invariant.
  (rerank_invariant live admitted depth es).2.1

-- Promise: no document id is returned twice, even when a graph entry and a
-- pending entry name the same document.
theorem rerank_ids_nodup
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : ((rerank live admitted depth es).ranked.map Entry.id).Nodup :=
  -- Third component of the loop invariant.
  (rerank_invariant live admitted depth es).2.2.1

-- A concrete pool showing why a pending estimate matters: with `LSearch = 1`
-- every node is live and admitted, the pool's code order is ids 1, 2, 3, and
-- the true nearest by full distance is id 2. Depth 1 takes only id 1, while
-- depth 2 (the pending backlog rule) reaches id 2.
theorem shallow_depth_misses_a_pending_neighbour :
    let pool : List Entry :=
      [⟨1, 0, 100⟩, ⟨2, 1, 0⟩, ⟨3, 2, 50⟩]
    let merged :=
      (rerank (fun _ => true) (fun _ => true) (depthFor 1 false) pool).ranked
    let backlogged :=
      (rerank (fun _ => true) (fun _ => true) (depthFor 1 true) pool).ranked
    merged.map Entry.id = [1]
    ∧ backlogged.map Entry.id = [1, 2] := by
  -- Compute both re-ranks.
  decide

end DiskAnnRerank
