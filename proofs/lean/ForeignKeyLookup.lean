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

-- A lookup constrains the foreign key while leaving any suffix unconstrained.
def selects (foreignKey : Nat) (entry : Nat × List Nat) : Prop :=
  entry.1 = foreignKey

-- Every suffix under the requested foreign key remains eligible.
theorem every_suffix_matches (foreignKey : Nat) (suffix : List Nat) :
    selects foreignKey (foreignKey, suffix) := rfl

-- A different parent's entries are not selected by this prefix.
theorem other_parent_excluded (foreignKey other : Nat) (suffix : List Nat)
    (different : other ≠ foreignKey) : ¬ selects foreignKey (other, suffix) := by
  exact different

end ForeignKeyLookup
