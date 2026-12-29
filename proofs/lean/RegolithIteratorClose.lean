-- A transaction owns its handle, and each open iterator holds one extra
-- reference. Closing an iterator drops its whole scan, not just the next
-- buffered value. Model RegolithIterator::close in regolith/iterator.rs.
namespace RegolithIteratorClose

-- A scan stands for the handle, cursor, page and any buffered entry together.
-- The number identifies which live scan the caller is holding.
abbrev IteratorState := Option Nat

-- Closing takes away the scan even if the caller keeps the outer iterator.
def close (_ : IteratorState) : IteratorState := none

-- Each live scan contributes one reference, even after its last row.
def owners : List IteratorState → Nat
  | [] => 0
  | none :: rest => owners rest
  | some _ :: rest => owners rest + 1

-- Closing any scan releases its reference once and leaves all peers alone.
theorem release (id : Nat) (peers : List IteratorState) :
    owners (some id :: peers) = owners (close (some id) :: peers) + 1 ∧
    owners (close (close (some id)) :: peers) = owners peers := by
  -- Expand the two possible heads, without changing any of the tail.
  exact ⟨rfl, rfl⟩

-- The transaction is the sole owner exactly when no iterator has a scan.
theorem sole_owner (xs : List IteratorState) :
    owners xs = 0 ↔ ∀ x ∈ xs, x = none := by
  -- An empty list owns nothing. For a longer list inspect the first scan.
  induction xs with
  | nil => simp [owners]
  | cons x xs ih =>
    -- A live first scan rules out a commit; a closed one leaves the tail.
    cases x <;> simp [owners, ih]

end RegolithIteratorClose

#print axioms RegolithIteratorClose.release
#print axioms RegolithIteratorClose.sole_owner
