-- A transaction owns its handle, and each open iterator holds one extra
-- reference. Closing an iterator drops its whole scan, not just the next
-- buffered value. Model RegolithIterator::close in regolith/iterator.rs.
namespace RegolithIteratorClose -- Keep the transaction ownership model together.

-- A scan stands for the handle, cursor, page and any buffered entry together.
-- The number identifies which live scan the caller is holding.
abbrev IteratorState := Option Nat

-- Closing takes away the scan even if the caller keeps the outer iterator.
def close (_ : IteratorState) : IteratorState := none

-- Each live scan contributes one reference, even after its last row.
def owners : List IteratorState → Nat
  | [] => 0 -- No iterator holds the transaction.
  | none :: rest => owners rest -- A closed iterator owns nothing.
  | some _ :: rest => owners rest + 1 -- Each live scan adds one reference.

-- Closing any scan releases its reference once and leaves all peers alone.
theorem release (id : Nat) (peers : List IteratorState) :
    owners (some id :: peers) = owners (close (some id) :: peers) + 1 ∧ -- Release one reference.
    owners (close (close (some id)) :: peers) = owners peers := by -- Closing twice leaves only the peers.
  -- Expand the two possible heads, without changing any of the tail.
  exact ⟨rfl, rfl⟩

-- The transaction is the sole owner exactly when no iterator has a scan.
theorem sole_owner (xs : List IteratorState) :
    owners xs = 0 ↔ ∀ x ∈ xs, x = none := by -- Compare the reference count with the visible states.
  -- An empty list owns nothing. For a longer list inspect the first scan.
  induction xs with
  | nil => simp [owners] -- With no scans the transaction is alone.
  | cons x xs ih => -- Check one iterator before considering the rest.
    -- A live first scan rules out a commit; a closed one leaves the tail.
    cases x <;> simp [owners, ih]

end RegolithIteratorClose -- End the model.

#print axioms RegolithIteratorClose.release -- Report what the release proof relies on.
#print axioms RegolithIteratorClose.sole_owner -- Do the same for the commit rule.
