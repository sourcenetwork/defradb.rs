/-!
A node opens a shared or owned store, or reloads its collections. Catalog
repairs can write even on a reload. The node must never repair a store with
a newer index or document layout, skip a necessary conversion, or convert
a current store. A newer index must be reported first.

Rust: crates/database/db/src/definition/migration/document_parts.rs
`check_document_format`, `migrate_document_parts`
Rust: crates/database/db/src/database/mod.rs
`finish_open`
Rust: crates/database/db/src/collection/ops/mod.rs
`load_collections`, `load_compatible_collections`
Rust: crates/database/db/src/definition/migration/format.rs
`check_index_format`
-/
namespace DocumentFormatGuard -- Check compatibility before a catalog repair.

-- Both loading an existing catalog and recovering a store must first be
-- able to read the index layout. A newer document layout is never migrated.
inductive Decision where -- Outcomes of the document check.
  | refuse | ready | migrate -- Stop, load directly, or convert at startup.
  deriving DecidableEq -- The outcomes must remain distinguishable.

def check (supported : Nat) : Option Nat → Decision -- Compare the stored document stamp to this reader.
  | none => .migrate -- Legacy stores have no stamp.
  | some v => if supported < v then .refuse else if v = supported then .ready else .migrate -- Never downgrade.

-- Check indexes first, so a newer index always refuses catalog repair.
def load (indexOk : Bool) (supported : Nat) (v : Option Nat) : Decision := -- Shared by open and reload.
  if indexOk then check supported v else .refuse -- Document conversion requires compatible indexes.

-- No choice of document stamp licenses opening an unsupported index.
theorem indexFirst (supported : Nat) (v : Option Nat) : load false supported v = .refuse := by -- Includes two future stamps.
  rfl -- The index guard ends the operation.

-- A newer document stamp stops the load even when the index is readable.
theorem future (supported v : Nat) (h : supported < v) : -- This node predates the writer.
    check supported (some v) = .refuse := by simp [check, h] -- The first comparison suffices.

-- A compatible current stamp needs no conversion.
theorem current (v : Nat) : check v (some v) = .ready := by simp [check] -- Equality selects the current case.

-- An older stamp requests conversion on open, not a refusal.
theorem older (v supported : Nat) (h : v < supported) : -- A known earlier format.
    check supported (some v) = .migrate := by simp [check, Nat.not_lt_of_gt h, Nat.ne_of_lt h] -- Neither newer nor current.

-- Missing stamps retain the legacy migration path.
theorem unstamped (v : Nat) : check v none = .migrate := rfl -- No version was recorded.

end DocumentFormatGuard -- Only compatible stores may proceed.
