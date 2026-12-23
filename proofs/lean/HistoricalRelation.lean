-- A journal stores the position of each related document version.
-- Reading an old book admits only author versions through the book's position.
-- Correspondence: crates/database/db/src/read/related_history.rs, versions_through.

-- Keep the stored positions that precede or equal the book's position.
def versionsThrough (cutoff : Nat) (positions : List Nat) : List Nat :=
  -- The journal iterator implements this upper bound.
  positions.filter (fun position => position <= cutoff)

-- Appending a later version cannot change the entries a historical read sees.
theorem lateVersionInvisible (cutoff position : Nat) (positions : List Nat)
    -- The arrival was strictly later than the book.
    (late : cutoff < position) :
    -- The reader sees the same version list before and after the arrival.
    versionsThrough cutoff (positions ++ [position]) = versionsThrough cutoff positions := by
  -- The later position fails the filter, leaving the original result intact.
  simp [versionsThrough, Nat.not_le.mpr late]
