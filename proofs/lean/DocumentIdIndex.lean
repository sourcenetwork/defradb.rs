-- An index takes the public name from the document, not its bag of fields.
-- A deferred read may have to look that name up. A missing name must not
-- become a null key, although an absent ordinary field still does.
-- Rust: crates/database/db/src/index/manager/value_extraction.rs index_field_values,
-- crates/database/db/src/index/manager/live.rs get_for_index and
-- crates/database/db/src/definition/migration/format.rs rebuild_indexes_owed.
namespace DocumentIdIndex -- Keep these rules local to this index model.

-- Outer none refuses a document; inner none is an actual null key.
def term (identity : Bool) (assigned mapped field : Option String) : Option (Option String) := -- Pick a column.
  if identity then -- Only the public name needs the identity channel.
    (assigned.orElse fun _ => mapped).map some -- Prefer an assigned ID to a lookup.
  else some field -- A missing ordinary value is still a valid key.

-- An assigned name wins even if a conflicting value appears in the ordinary fields.
theorem assigned_wins (id : String) (mapped field : Option String) : -- Arbitrary inputs.
    term true (some id) mapped field = some (some id) := by -- The ID is present.
  rfl -- The first branch needs no lookup.

-- A short-ID reader with a mapping produces the same key as a live write.
theorem hydrated_matches_live (id : String) (field : Option String) : -- Any stored row.
    term true none (some id) field = term true (some id) none field := by -- Compare both routes.
  rfl -- Both take the same public name.

-- With neither source, no identity entry is admitted.
theorem missing_refused (field : Option String) : term true none none field = none := by -- Even with a field.
  rfl -- There is no name to wrap.

-- Missing ordinary fields remain null, even on named documents.
theorem ordinary_null (id : String) : term false (some id) none none = some none := by -- A real null entry.
  rfl -- This branch ignores the name.

-- Different public names cannot share a term, even without a short-ID suffix.
theorem distinct (a b : String) (different : a ≠ b) : -- Two documents.
    term true (some a) none none ≠ term true (some b) none none := by -- Their full terms differ.
  rw [assigned_wins, assigned_wins] -- Both live terms are wrapped names.
  simp [different] -- Equal wrapped terms would force equal names.

-- Selective upgrades owe older JSON keys and pre-nine identity keys independently.
def stale (version : Nat) (identity json : Bool) : Bool := -- For ordered formats five through nine.
  (version < 8 && json) || (version < 9 && identity) -- A composite can need both fixes.

-- Every old ordered identity index is rebuilt, even without a JSON field.
theorem old_identity (version : Nat) (old : version < 9) (json : Bool) : -- Before format nine.
    stale version true json = true := by -- A fresh walk is owed.
  simp [stale, old] -- The identity condition alone suffices.

-- Format eight has no JSON-only debt, and current stores have no encoding debt.
theorem selective (identity json : Bool) : -- Test both boundaries for any column mix.
    stale 8 identity json = identity ∧ stale 9 identity json = false := by -- Only identity changes.
  simp [stale] -- Evaluate both cutoffs.

end DocumentIdIndex -- End of the index rules.
