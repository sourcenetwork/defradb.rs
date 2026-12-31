/-!
# DiskAnnRerank: re-ranking one candidate pool behind a pending backlog

The story, in plain words. A DiskANN search walks the graph, then scans
the pending log of writes not yet merged into the graph, and appends the
pending candidates to the graph's candidate list. The whole pool is sorted
by coarse product-quantization code distance. The search then reads full
vectors in that code order, skipping a document it already saw in this
search, a document the query filter refuses, or a deleted document, and
keeps the live admitted results of the first `depth` slots.

A slot is the copies of one code: documents that hold the same vector share
a code, so the sorted pool holds them side by side. They take one slot
between them, and every one of them is kept once its slot is taken, so a
corpus that stores each vector five times still re-ranks `depth` different
vectors rather than `depth / 5`. A pending candidate carries no code and is
a slot of its own.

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
* the re-rank collects more than `depth` slots (`rerank_within_depth`);
* a copy of the slot just taken is left out because the depth is reached
  (`a_copy_of_the_last_slot_is_kept`), or every copy takes a slot of its own
  and crowds a distinct neighbour out (`copies_share_one_slot`);
* the walk's candidate list, which keeps the nearest `l` slots after each
  expansion, holds more than `l` of them or cuts a slot between its copies
  (`fit_slots_within`, `fit_is_prefix`, `a_group_takes_one_place`);
* a pending backlog fails to double the depth, or a merged index pays the
  doubled depth (`depth_behind_backlog`, `merged_pays_none`);
* a shallow depth (`LSearch`) misses a true neighbour that `2 * LSearch`
  finds (`shallow_depth_misses_a_pending_neighbour`).

The concurrent candidate-list construction and depth choice are modeled by
`proofs/tla/DiskAnnRerank.tla` (`INV_DeepBehindBacklog`,
`INV_MergedPaysNone`, `INV_RankedEachIdOnce`, `INV_RankedLiveAdmitted`,
`INV_RankedCount`); this file proves the per-search list and depth laws.

Rust anchors: `DiskAnn::search_graph`, `DiskAnn::pending_candidates`, `fit`
and `same_slot` (`crates/database/db/src/index/vector/engine/diskann/graph.rs`).
-/

namespace DiskAnnRerank

-- One candidate in the code-sorted pool: the document it names, its coarse
-- code distance, and its full-vector distance.
structure Entry where
  -- The document id.
  id : Nat
  -- The coarse product-quantization distance used to sort the pool; copies of
  -- one code share it.
  code : Nat
  -- The full-vector distance used to rank the re-ranked results.
  full : Nat
  -- Whether the entry came from the pending scan, which carries no code.
  pending : Bool := false
deriving DecidableEq, Repr

-- Whether two neighbouring entries are copies of one code, which share a slot
-- of the depth. A pending entry is always a slot of its own. (Rust:
-- `same_slot`.)
def sameSlot (a b : Entry) : Bool :=
  -- Only graph entries have a code, and copies share it.
  !a.pending && !b.pending && a.code == b.code

-- Whether `e` is another copy of the code of the last entry kept.
def copyOfLast (ranked : List Entry) (e : Entry) : Bool :=
  match ranked.getLast? with
  -- The last entry kept names the slot `e` would join.
  | some last => sameSlot last e
  -- Nothing kept yet: `e` opens the first slot.
  | none => false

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
-- order, every document id the search has already seen, and how many slots
-- the results fill.
structure Scan where
  -- Results pushed by the loop, in pool order.
  ranked : List Entry
  -- Ids inserted into the shared `seen` set.
  seen : List Nat
  -- The slots the results fill: copies of one code count once.
  slots : Nat
deriving DecidableEq, Repr

-- One step of the re-rank loop over candidate `e`. (Rust: the body of
-- `for candidate in candidates` in `search_graph`.)
def keep
    (live admitted : Nat → Bool)
    (depth : Nat)
    (e : Entry)
    (s : Scan)
    : Scan :=
  -- Stop once `depth` slots are held, unless `e` is a copy of the last slot.
  if decide (depth ≤ s.slots) && !copyOfLast s.ranked e then s
  -- A document already seen (for example its graph and pending entries) is skipped.
  else if s.seen.contains e.id then s
  -- Record the id in `seen`; keep the entry only when live and admitted. It
  -- opens a slot unless it is a copy of the last one.
  else if live e.id && admitted e.id then
    { ranked := s.ranked ++ [e], seen := e.id :: s.seen,
      slots := if copyOfLast s.ranked e then s.slots else s.slots + 1 }
  -- A refused or deleted candidate records its id but takes no result slot.
  else
    { ranked := s.ranked, seen := e.id :: s.seen, slots := s.slots }

-- The whole re-rank: scan the code-sorted pool from left to right.
def rerank
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : Scan :=
  -- Fold the loop step over the pool, starting empty.
  es.foldl (fun s e => keep live admitted depth e s) { ranked := [], seen := [], slots := 0 }

-- The invariants the loop keeps at every step: the results fill at most
-- `depth` slots, every result is live and admitted, result ids are distinct,
-- and every ranked id is also in `seen`.
def ScanInvariant
    (live admitted : Nat → Bool)
    (depth : Nat)
    (s : Scan)
    : Prop :=
  -- The results fill at most `depth` slots.
  s.slots ≤ depth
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
    : ScanInvariant live admitted depth { ranked := [], seen := [], slots := 0 } := by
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
  by_cases hfull : (decide (depth ≤ s.slots) && !copyOfLast s.ranked e) = true
  · -- Depth reached and `e` opens a new slot: the state is unchanged.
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
        · -- The slots stay under `depth`: a copy opens none, and any other
          -- entry only gets here while a slot is free.
          by_cases hcopy : copyOfLast s.ranked e = true
          · simpa [hcopy] using hlen
          · simp only [hcopy, Bool.false_eq_true, if_false]
            simp only [Bool.not_eq_true] at hcopy
            simp only [hcopy, Bool.not_false, Bool.and_true, decide_eq_true_eq] at hfull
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

-- Promise: the results of the re-rank fill at most `depth` slots, however many
-- copies each slot holds.
theorem rerank_within_depth
    (live admitted : Nat → Bool)
    (depth : Nat)
    (es : List Entry)
    : (rerank live admitted depth es).slots ≤ depth :=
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
      [{ id := 1, code := 0, full := 100 }, { id := 2, code := 1, full := 0 },
       { id := 3, code := 2, full := 50 }]
    let merged :=
      (rerank (fun _ => true) (fun _ => true) (depthFor 1 false) pool).ranked
    let backlogged :=
      (rerank (fun _ => true) (fun _ => true) (depthFor 1 true) pool).ranked
    merged.map Entry.id = [1]
    ∧ backlogged.map Entry.id = [1, 2] := by
  -- Compute both re-ranks.
  decide

-- Promise: a copy of the slot just taken is kept even once the depth is
-- reached, when it is live, admitted and not seen: a slot is never cut in the
-- middle of its copies.
theorem a_copy_of_the_last_slot_is_kept
    (live admitted : Nat → Bool)
    (depth : Nat)
    (e : Entry)
    (s : Scan)
    (hcopy : copyOfLast s.ranked e = true)
    (hunseen : s.seen.contains e.id = false)
    (hlive : live e.id = true)
    (hadmitted : admitted e.id = true)
    : e ∈ (keep live admitted depth e s).ranked := by
  -- The depth guard needs a new slot, the seen guard an unseen id; neither fires.
  unfold keep
  have hno : e.id ∉ s.seen := fun h => by simp [h] at hunseen
  simp [hcopy, hno, hlive, hadmitted]

-- Promise: a pending entry carries no code, so it never shares a slot.
theorem pending_entries_take_a_slot_each :
    sameSlot { id := 1, code := 0, full := 0, pending := true }
             { id := 2, code := 0, full := 0, pending := true } = false := by
  -- Compute the comparison.
  decide

-- A concrete pool: ids 1, 2, 3 are copies of one code, 4 and 5 are distinct
-- vectors behind them in code order, and every node is live and admitted. With
-- `LSearch = 2` the copies fill one slot, so the re-rank keeps all three of
-- them and the nearest distinct neighbour 4; a rule that gave every copy a
-- slot would stop after ids 1 and 2 and never reach 4. The result fills 2
-- slots with 4 entries, so `k` counts the entries.
theorem copies_share_one_slot :
    let pool : List Entry :=
      [{ id := 1, code := 0, full := 0 }, { id := 2, code := 0, full := 0 },
       { id := 3, code := 0, full := 0 }, { id := 4, code := 1, full := 5 },
       { id := 5, code := 2, full := 9 }]
    let result := rerank (fun _ => true) (fun _ => true) 2 pool
    result.ranked.map Entry.id = [1, 2, 3, 4] ∧ result.slots = 2 := by
  -- Compute the re-rank.
  decide

-- The walk's candidate list. After each expansion the walk sorts its frontier
-- by code distance and keeps the nearest `l` slots, the copies of one code
-- counting as one. (Rust: `fit`.)

-- How many slots a list holds when `prev` is the entry just before it: an entry
-- opens a slot unless it is a copy of the one before.
def slotsFrom (prev : Option Entry) : List Entry → Nat
  | [] => 0
  | e :: rest =>
    (if prev.any (fun p => sameSlot p e) then 0 else 1) + slotsFrom (some e) rest

-- The slots of a whole list.
def slotsOf (es : List Entry) : Nat := slotsFrom none es

-- The nearest `l` slots of a sorted list: stop at the first entry that would
-- open slot `l + 1`, `slots` being how many are open so far.
def fitFrom (l : Nat) (prev : Option Entry) (slots : Nat) : List Entry → List Entry
  | [] => []
  | e :: rest =>
    if !(prev.any (fun p => sameSlot p e)) && l ≤ slots then []
    else e :: fitFrom l (some e)
      (if prev.any (fun p => sameSlot p e) then slots else slots + 1) rest

-- The frontier after a walk step. (Rust: `fit`.)
def fit (l : Nat) (es : List Entry) : List Entry := fitFrom l none 0 es

-- The slots that `fitFrom` keeps, added to those already open, stay within `l`.
theorem fitFrom_slots_within
    (l : Nat)
    : ∀ (es : List Entry) (prev : Option Entry) (slots : Nat),
      slots ≤ l → slots + slotsFrom prev (fitFrom l prev slots es) ≤ l
  | [], prev, slots, h => by
    -- Nothing kept, nothing added.
    simp [fitFrom, slotsFrom, h]
  | e :: rest, prev, slots, h => by
    unfold fitFrom
    cases hc : prev.any (fun p => sameSlot p e) with
    | true =>
      -- A copy of the entry before opens no slot.
      have ih := fitFrom_slots_within l rest (some e) slots h
      simp only [slotsFrom, hc, Bool.not_true, Bool.false_and, Bool.false_eq_true,
        if_true, if_false, Nat.zero_add]
      exact ih
    | false =>
      -- Any other entry opens one, and is only kept while a slot is free.
      by_cases hfull : l ≤ slots
      · simp [hc, hfull, slotsFrom]
        omega
      · have ih := fitFrom_slots_within l rest (some e) (slots + 1) (by omega)
        simp only [slotsFrom, hc, Bool.not_false, Bool.true_and, decide_eq_true_eq, hfull,
          if_false, Bool.false_eq_true]
        omega

-- Promise: the frontier holds at most `l` slots, however many copies each has.
theorem fit_slots_within (l : Nat) (es : List Entry) : slotsOf (fit l es) ≤ l := by
  -- Start from no slots open.
  have := fitFrom_slots_within l es none 0 (Nat.zero_le l)
  simpa [fit, slotsOf] using this

-- Promise: the frontier is a prefix of the sorted list, so a slot is cut only
-- after the copies of the slot before it.
theorem fit_is_prefix
    (l : Nat)
    : ∀ (es : List Entry) (prev : Option Entry) (slots : Nat),
      fitFrom l prev slots es <+: es
  | [], prev, slots => by simp [fitFrom]
  | e :: rest, prev, slots => by
    unfold fitFrom
    split
    · exact List.nil_prefix
    · obtain ⟨t, ht⟩ := fit_is_prefix l rest (some e) _
      exact ⟨t, by rw [List.cons_append, ht]⟩

-- A concrete frontier: ids 1, 2, 3 are copies of one code and 4, 5 are distinct
-- vectors behind them. With `l = 2` the copies take one place, so the frontier
-- keeps all three and the nearest distinct neighbour; a place for each copy
-- would have kept 1 and 2 only.
theorem a_group_takes_one_place :
    let sorted : List Entry :=
      [{ id := 1, code := 0, full := 0 }, { id := 2, code := 0, full := 0 },
       { id := 3, code := 0, full := 0 }, { id := 4, code := 1, full := 5 },
       { id := 5, code := 2, full := 9 }]
    (fit 2 sorted).map Entry.id = [1, 2, 3, 4] := by
  -- Compute the cut.
  decide

end DiskAnnRerank
