/-!
A receiver can replace a live recovery record but cannot spend bytes still
occupied by evidence. A transaction pays only for growth, both for one sender
and for the whole receiver. A smaller record can drain an overfull old store.
Rust: `ByteChanges::publish` in `crates/database/p2p/src/sync/pending_store/bytes.rs`
and `bounded_identifier` in `crates/database/p2p/src/message/pushlog.rs`.
-/
namespace PendingDagBytes

-- A bill is the sum of the live, retained and unrelated rows in the store.
def bill (live evidence other : Nat) := live + evidence + other

-- A transaction may only increase a bill within the configured ceiling.
def fits (before after cap : Nat) : Prop := after ≤ before ∨ after ≤ cap

-- Promise: replacing a live row credits that row once and no other row.
theorem replace_exact (old new evidence other : Nat) :
    bill old evidence other - old + new = bill new evidence other := by
  unfold bill -- The evidence and unrelated rows remain on both sides.
  omega

-- Promise: a retained row still reduces the room for every later addition.
theorem retained_counts (new evidence other cap : Nat) (growth : 0 < new)
    (allowed : fits (bill 0 evidence other) (bill new evidence other) cap) :
    new + evidence + other ≤ cap := by
  unfold fits bill at allowed -- Growth rules out the non-increasing branch.
  omega

-- Promise: a re-push is still charged after the evidence alone is removed.
theorem expire_exact (live evidence other : Nat) :
    bill live evidence other - evidence = bill live 0 other := by
  unfold bill -- Only one of the two claims is being retired.
  omega

-- Promise: no larger replacement can cross either the peer or total bound.
theorem shared_limits (old new peerRest totalRest peerCap totalCap : Nat)
    (growth : old < new)
    (peer : fits (old + peerRest) (new + peerRest) peerCap)
    (allRows : fits (old + totalRest) (new + totalRest) totalCap) :
    new + peerRest ≤ peerCap ∧ new + totalRest ≤ totalCap := by
  unfold fits at peer allRows -- Both checks use the same committed change.
  omega

-- Promise: the three individually checked strings together use at most 12 KiB.
theorem bounded_fields (doc collection creator : Nat) (d : doc ≤ 4096)
    (c : collection ≤ 4096) (a : creator ≤ 4096) :
    doc + collection + creator ≤ 12288 := by
  omega -- Lengths are UTF-8 byte counts, not character counts.

end PendingDagBytes
