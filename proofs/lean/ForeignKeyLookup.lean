/-!
A relation knows its foreign key, not the other columns of a composite index.
Its lookup therefore supplies a prefix for composite indexes and a full key
for a single-column index. All four relation lookup paths use this decision.
Rust owner: crates/engine/query/src/planner/index_selection/types.rs IndexScanType::leading_value.
-/
namespace ForeignKeyLookup

-- The selected index has one field, or more than one field.
def usesPrefix (fields : Nat) : Bool := decide (1 < fields)

-- A partial composite key always selects a prefix rather than an exact key.
theorem composite_uses_prefix (fields : Nat) (composite : 1 < fields) :
    usesPrefix fields = true := by simp [usesPrefix, composite]

-- A one-column foreign-key index keeps its existing exact lookup.
theorem single_keeps_exact : usesPrefix 1 = false := by decide

-- Each number stands for one complete encoded field, not a byte of a field.
-- IndexScanType::leading_value supplies exactly the known field.
def supplied (foreignKey : Nat) : List Nat := [foreignKey]

-- crates/engine/storage/src/index/range_iterator.rs new_prefix_with appends
-- the supplied fields to the index header. The iterator accepts any suffix.
def selects (header values entry : List Nat) : Prop :=
  ∃ rest, entry = (header ++ values) ++ rest

-- Every suffix under the requested foreign key remains eligible.
theorem every_suffix_matches (header : List Nat) (foreignKey : Nat) (suffix : List Nat) :
    selects header (supplied foreignKey) (header ++ foreignKey :: suffix) := by
  exact ⟨suffix, by simp [supplied]⟩ -- The remaining fields form the suffix.

-- A different parent's entries are not selected by this prefix.
theorem other_parent_excluded (header : List Nat) (foreignKey other : Nat) (suffix : List Nat)
    (different : other ≠ foreignKey) :
    ¬ selects header (supplied foreignKey) (header ++ other :: suffix) := by
  rintro ⟨rest, matchKey⟩ -- Suppose the other parent's key starts with the scan prefix.
  simp [supplied, different] at matchKey -- The first fields after the header disagree.

-- Omitting the bound value would admit every parent in this index.
theorem empty_prefix_scans_all (header entry : List Nat) :
    selects header [] (header ++ entry) := by
  exact ⟨entry, by simp⟩ -- Only the header needs to match.

end ForeignKeyLookup
