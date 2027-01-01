/-!
A refresh replaces an old summary after a source changes. Purge and truncate
must release the removed document’s series claim, but never another view’s
claim or a newer winner for the same series.

Rust owner: crates/database/db/src/collection/ops/purge.rs
`purge_rows`.

Rust owner: crates/database/db/src/collection/ops/truncate/all.rs
`truncate_chunk_in`, `note_created_during_truncate`.

Rust owner: crates/database/db/src/collection/series.rs
`release_series`, `claim_series`.
-/
namespace RollupClaims

-- A rollup is removed, then a refresh builds a new document for its series.
-- Deleting the old row must not release a newer winner. A different view
-- can summarize the same source and has its own independent claim.

abbrev Key := Nat × Nat -- collection root and series
abbrev Claims := Key → Option Nat -- one optional owner per key

def release (claims : Claims) (atKey : Key) (old : Nat) : Claims := -- use the value before deletion
  fun k => if k = atKey ∧ claims k = some old then none else claims k -- compare before removing

def claim (owner : Option Nat) (candidate : Nat) : Option Nat := -- elect a document for this series
  owner.or (some candidate) -- an incumbent wins every later attempt

theorem replace (claims : Claims) (k : Key) (a b : Nat) (h : claims k = some a) : -- remove the actual owner
    claim (release claims k a k) b = some b := by -- a distinct genesis is also admissible
  simp [release, h, claim, Option.or] -- the caller sees a vacant key

theorem preserve (claims : Claims) (k : Key) (a b c : Nat) (h : claims k = some b) (ne : b ≠ a) : -- stale delete
    claim (release claims k a k) c = some b := by -- neither cleanup nor a third writer can take b's slot
  simp [release, h, ne, claim, Option.or] -- the owner comparison fails

theorem scope (claims : Claims) (here other : Key) (a : Nat) (ne : other ≠ here) : -- another root or series
    release claims here a other = claims other := by -- independent even when owners coincide
  simp [release, ne] -- no other key qualifies

end RollupClaims
