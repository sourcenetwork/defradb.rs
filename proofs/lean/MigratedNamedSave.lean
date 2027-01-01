/-!
A caller saves an existing document by ID after a lens has added a default flag.
A save must never skip that migration, lose a supplied false, change the ID or publish a discarded edit.
Both automatic and explicit transactions must patch the row at the active version.

Rust: crates/engine/query/src/plan/mutation/upsert.rs
`upsert_by_id`
Rust: crates/engine/query/src/runner/mutation.rs
`execute_single_mutation`
-/
namespace MigratedNamedSave -- Model an edit at the current schema version.

-- John has a stored name but no verification flag. The active lens supplies
-- true. A save changes only the fields the caller actually supplied.
def patch (supplied : Option Bool) := supplied.getD true -- The migrated row is the base.

-- An omitted field retains the value computed by the lens.
theorem omitted : patch none = true := rfl -- No explicit override.

-- A caller can explicitly set either Boolean, including false.
theorem overrideValue (value : Bool) : patch (some value) = value := by -- The caller supplies a Boolean.
  rfl -- Presence, not truthiness, decides whether to override.

-- A fresh transaction sees a committed patch, or the original migrated value.
def readAfter (commit : Bool) (supplied : Option Bool) := -- Read the row in a new transaction.
  if commit then patch supplied else true -- Discard also rolls back any write-back.

-- Discard never publishes the patch, even when it changed true to false.
theorem discard (supplied : Option Bool) : readAfter false supplied = true := by -- The caller cancels this save.
  rfl -- The old row still needs its lens.

end MigratedNamedSave -- Finish the named save model.
