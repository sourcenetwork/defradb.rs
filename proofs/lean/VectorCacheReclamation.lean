-- A search can still hold an old code table when its index discards that table.
-- The table keeps its charge until its last reader leaves. Only then can a
-- different index spend the room. The counter follows both live and retired tables.
-- The swap is CodeCache::reclaim in
-- crates/database/db/src/index/vector/engine/diskann/cache.rs.

namespace VectorCacheReclamation

-- Swapping the table out moves its charge to retirement without freeing room.
theorem retire_conserves (other live retired : Nat) :
    other + live + retired = other + (retired + live) := by
  -- Both sides add exactly the same three charges.
  omega

-- Dropping the last reference gives back precisely the retired table's charge.
theorem release_conserves (other retired : Nat) :
    other + retired - retired = other := by
  -- The counter held the entire charge, so subtraction cancels it.
  omega

-- A later admission spends only available room, including while readers drain.
theorem admit_within_limit (other retired request limit : Nat)
    (fits : other + retired + request ≤ limit) :
    other + request + retired ≤ limit := by
  -- A retired table counts just like a published table.
  omega

end VectorCacheReclamation
