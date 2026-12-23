-- A node has a limited number of neighbor slots.
-- Give each eligible vector one slot before filling with copies.
-- A small search reads the records directly, so its answer is independent of the graph.
-- Rust: Heuristic::select in crates/database/db/src/index/vector/engine/select/heuristic.rs
-- and Hnsw::search_with_ef_where in crates/database/db/src/index/vector/engine/hnsw/search.rs.

namespace HnswBreadth

-- Vector classes are represented by natural numbers.
-- The selection pass has separated the eligible representatives from their copies.
def links (representatives copies : List Nat) (capacity : Nat) : List Nat :=
  -- Representatives go first, and the list stops at the capacity.
  (representatives ++ copies).take capacity

-- When there is room for every representative, each one precedes all copies.
theorem representatives_first (representatives copies : List Nat) (capacity : Nat)
    (room : representatives.length ≤ capacity) :
    (links representatives copies capacity).take representatives.length = representatives := by
  -- Taking the shorter prefix after the longer one is the same as taking it once.
  simp [links, List.take_take, Nat.min_eq_left room, List.take_append]

-- A copy with a different base still fills the first spare slot.
theorem copy_fills_spare_slot (representative copy : Nat) :
    links [representative] [copy] 2 = [representative, copy] := by
  -- Appending the deferred copy gives two links, which fit.
  rfl

-- Taking links never exceeds the node's capacity.
theorem links_bounded (representatives copies : List Nat) (capacity : Nat) :
    (links representatives copies capacity).length ≤ capacity := by
  -- The prefix length is the smaller of the input length and the capacity.
  simp [links, List.length_take, Nat.min_le_left]

-- The exact path sees stored records independently from reachable graph records.
def searched (stored reachable : List Nat) (breadth : Nat) : List Nat :=
  -- Take the graph path only when the stored records exceed the budget.
  if stored.length ≤ breadth then stored else reachable

-- A search within budget sees every stored record even if the graph cannot reach it.
theorem small_search_reads_all (stored reachable : List Nat) (breadth : Nat)
    (fits : stored.length ≤ breadth) :
    searched stored reachable breadth = stored := by
  -- The size check selects the stored records.
  simp [searched, fits]

-- A stale count cannot turn an incomplete scan into an exact answer.
theorem large_search_uses_graph (stored reachable : List Nat) (breadth : Nat)
    (tooLarge : breadth < stored.length) :
    searched stored reachable breadth = reachable := by
  -- More records than the budget select the graph, even if a scan was attempted.
  simp [searched, Nat.not_le.mpr tooLarge]

end HnswBreadth
