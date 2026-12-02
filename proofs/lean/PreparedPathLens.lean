/-! A prepared path-only module saves its bytes, not a mutable file name.
Replacing the file cannot change execution. Recovery from old storage uses
the same saved bytes. Modules already containing bytes are left untouched.
Rust: crates/database/db/src/definition/migration/committed_lenses.rs PreparedLens::new;
crates/database/db/src/definition/migration/prepared_path.rs recover_path_modules.
-/
namespace PreparedPathLens
-- A module has an optional path and optional bytes; flags and arguments are opaque.
structure Module where
  -- The original filename, if any.
  path : Option String
  -- The executable bytes, if any.
  bytes : Option (List Nat)
  -- Everything not involved in source selection is preserved.
  metadata : List Nat
  deriving DecidableEq
-- Only path-only modules are replaced by their prepared bytes.
def freeze (module : Module) (prepared : List Nat) : Module :=
  -- Existing byte configurations keep path-first compatibility.
  if module.path.isSome && module.bytes.isNone then
    -- Clearing the path prevents the runtime from opening it again.
    { module with path := none, bytes := some prepared }
  else module
-- A path-only module executes the exact prepared bytes.
theorem prepared_bytes (path : String) (bytes metadata : List Nat) :
    freeze ⟨some path, none, metadata⟩ bytes = ⟨none, some bytes, metadata⟩ := by
  -- The path-only branch is selected by definition.
  simp [freeze]
-- A dual-source module keeps its original configuration.
theorem dual_source_unchanged (path : String) (bytes prepared metadata : List Nat) :
    freeze ⟨some path, some bytes, metadata⟩ prepared = ⟨some path, some bytes, metadata⟩ := by
  -- Existing bytes disable normalization.
  simp [freeze]
-- Freezing never changes the flags or arguments.
theorem metadata_preserved (module : Module) (bytes : List Nat) :
    (freeze module bytes).metadata = module.metadata := by
  -- Either branch keeps the same metadata.
  simp only [freeze]
  split <;> rfl
-- The verified DAG decoder returns bytes only if they match the expected identity.
-- Hashes are assumed collision-free here; Rust checks every fetched block's CID.
def recover (expected stored : List Nat) : Option (List Nat) :=
  -- A mismatched block is refused rather than replaced by a filesystem read.
  if stored = expected then some stored else none
-- Every successful recovery returns exactly the expected bytes.
theorem recovery_exact (expected stored actual : List Nat)
    (accepted : recover expected stored = some actual) : actual = expected := by
  -- Split on the identity check; the mismatch branch cannot succeed.
  unfold recover at accepted
  split at accepted
  · cases accepted
    assumption
  · cases accepted
end PreparedPathLens
