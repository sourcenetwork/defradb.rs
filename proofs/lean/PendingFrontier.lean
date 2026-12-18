/-!
# PendingFrontier: a small index does not forget a wide document

The window and eligibility theorems are about a rebuild after a successful
full walk: sort the distinct missing CIDs, then keep the prefix that fits.
The receiver still has the head, so truncation must leave it eligible for
a fresh look when an unindexed dependency arrives. Between rebuilds the
Rust code retains existing links, adds newly discovered links in discovery
order, and tracks omissions separately; the list length does not model it.
The admission read of a stale complete window is outside these theorems.
`PendingFrontierProbe.tla` models candidate selection and revalidation;
the DB-backed probe tests cover the presence check and subsequent walk.

A fetch may also learn that a connected peer has a missing field. That peer
belongs ahead of old fallbacks, including when it was already a fallback; the
bounded rotation must not gain a duplicate or an extra place.

Rust: `crates/database/p2p/src/sync/manager/pending.rs` `insert`,
`replace_missing`; `crates/database/p2p/src/sync/manager/process/pending_dag.rs`
`awaits_block` (eligibility within the offered collection, not
admission; `PendingFrontierProbe.tla` checks which scopes are probed);
`crates/database/p2p/src/sync/coordinator/dag_context.rs` `with_discovered_provider`
(one discovered alternate, after the source and any earlier live prefix).
-/

namespace PendingFrontier

-- CID numbers stand for the sorted, distinct CIDs from a successful walk.
def resident (limit : Nat) (missing : List Nat) : List Nat :=
  missing.take limit -- Keep only the first places that fit.

-- A root is a candidate for checking an arrival, not proof that it needs it.
def eligible (limit : Nat) (missing : List Nat) (arrival : Nat) : Prop :=
  arrival ∈ resident limit missing ∨ limit < missing.length -- Indexed, or some links omitted.

-- Every root uses no more index places than its own limit.
theorem resident_bounded (limit : Nat) (missing : List Nat) :
    (resident limit missing).length ≤ limit := by
  -- The prefix has the smaller of the requested and available lengths.
  simp only [resident, List.length_take]
  exact Nat.min_le_left _ _

-- Any actually absent leaf remains eligible for checking, indexed or not.
theorem absent_eligible (limit : Nat) (missing : List Nat) (leaf : Nat)
    (absent : leaf ∈ missing) : eligible limit missing leaf := by
  -- If the full list fits, its whole contents are in the window.
  by_cases fits : missing.length ≤ limit
  · left
    simpa [resident, List.take_of_length_le fits] using absent
  -- Otherwise the omission keeps the root eligible for a full check.
  · exact Or.inr (Nat.lt_of_not_ge fits)

-- With one index place, reading the first leaf makes the next leaf resident.
theorem refill_selects_next (arrived next : Nat) (rest : List Nat) :
    resident 1 (arrived :: next :: rest) = [arrived] ∧
      resident 1 (next :: rest) = [next] := by
  -- Before delivery the first item is the old leaf; afterwards it is the next.
  simp [resident]

-- Model only the suffix after the unchanged prefix of already discovered peers.
-- The live peer is neither the source nor in that prefix. A place remains:
-- spare = limit - prefix.length - 1, and fallbacks is the unpromoted suffix.
-- Rust leaves a peer already in the prefix in place and drops a new peer if
-- the prefix fills the rotation. Neither no-op calls for this promotion.
def promote (spare : Nat) (live : Nat) (fallbacks : List Nat) : List Nat :=
  live :: (fallbacks.filter (· != live)).take spare -- Remove its old occurrence, then cap the tail.

-- Promoting a live peer fits a rotation with one place plus the spare places.
theorem promoted_within_bound (spare live : Nat) (fallbacks : List Nat) :
    (promote spare live fallbacks).length ≤ spare + 1 := by
  -- Adding the head costs exactly one place above a bounded tail.
  simp only [promote, List.length_cons, List.length_take]
  exact Nat.succ_le_succ (Nat.min_le_left _ _)

-- If the live peer was already a fallback, it cannot appear twice after promotion.
theorem promoted_not_duplicated (spare live : Nat) (fallbacks : List Nat) :
    live ∉ (promote spare live fallbacks).tail := by
  -- Any peer in the truncated tail was in the filtered fallbacks first.
  intro stillThere
  have inFiltered : live ∈ fallbacks.filter (· != live) :=
    List.mem_of_mem_take stillThere
  -- But the filter removed the live peer from that tail.
  simpa using (List.mem_filter.mp inFiltered).2

end PendingFrontier
