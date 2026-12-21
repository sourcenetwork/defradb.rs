/-! A transaction remembers the latest downsample definition it created.
Invalidating its cache keeps that definition. Patching it off or deleting it
removes its plan. Each key below stands for one collection identity.
Rust: crates/database/db/src/txn/catalog.rs Collections::follow_created_definition,
Catalog::uncache, Catalog::invalidate and Catalog::remove. -/
namespace DownsampleCatalog
-- A present slot holds the latest enabled definition's version.
abbrev Catalog := Nat → Option Nat
-- Deletion forgets exactly its own collection, including an uncached one.
def forget (catalog : Catalog) (key : Nat) : Catalog :=
  fun selected => if selected = key then none else catalog selected
-- A cached generation updates a created collection's remembered definition.
def follow (created enabled : Bool) (catalog : Catalog) (key version : Nat) : Catalog :=
  if created then
    if enabled then fun selected => if selected = key then some version else catalog selected
    else forget catalog key
  else catalog
-- Cache invalidation changes no staged definition.
def invalidate (catalog : Catalog) : Catalog := catalog
-- An enabled created collection follows its latest cached generation.
theorem latest_generation_is_kept (catalog : Catalog) (key version : Nat) :
    follow true true catalog key version key = some version := by
  -- The matching key takes the new version.
  simp [follow]
-- Patching a created collection off removes the staged plan.
theorem patch_off_removes (catalog : Catalog) (key version : Nat) :
    follow true false catalog key version key = none := by
  -- Disabled definitions take the same forgetting path as deletion.
  simp [follow, forget]
-- Invalidating any cache leaves the staged version intact.
theorem invalidation_preserves (catalog : Catalog) : invalidate catalog = catalog := by
  -- Invalidation deliberately has no staged-state effect.
  rfl
-- Deleting or deactivating a collection removes its own plan.
theorem removal_forgets (catalog : Catalog) (key : Nat) : forget catalog key key = none := by
  -- The removed key cannot survive in the staged set.
  simp [forget]
-- Removing one collection never erases another collection's plan.
theorem removal_preserves_other (catalog : Catalog) (key other : Nat) (different : other ≠ key) :
    forget catalog key other = catalog other := by
  -- The nonmatching slot is unchanged.
  simp [forget, different]
-- A collection merely loaded by the transaction is not a staged creation.
theorem loaded_is_not_created (catalog : Catalog) (enabled : Bool) (key version : Nat) :
    follow false enabled catalog key version = catalog := by
  -- Only the transaction's own creations update staged definitions.
  rfl
end DownsampleCatalog
