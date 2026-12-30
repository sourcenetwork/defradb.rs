/-!
Two migrations can try to register the same index name in the public catalog.
The first successful entry fixes both its table and its definition.
A replay may skip the entry or report a collision but must never replace it.

Rust: crates/database/pg-compat/src/handler/execute.rs
`execute_sql`, `register_index`
-/
namespace PgIndexName -- Two migrations can try to register the same index name in the public catalog.

abbrev Entry := Nat × Nat -- One table identifier and one column-list identifier.

def register (old : Option Entry) (proposed : Entry) (skip : Bool) : Option Entry × Bool := -- Return the final entry and whether the command succeeds.
  match old with -- Inspect the current owner at publication time.
  | none => (some proposed, true) -- Install the first definition even with IF NOT EXISTS.
  | some original => (some original, skip) -- Only the optional form can report success on collision.

-- Every replay preserves the first table and definition regardless of the proposed replacement.
theorem replay (first other : Entry) (a b : Bool) : -- Check both ordinary and optional declarations.
    register (register none first a).1 other b = (some first, b) := by -- Creation followed by a collision behaves like a single installation.
  rfl -- The second lookup necessarily sees the first entry.

-- A conditional reissue is idempotent for both empty and populated slots.
theorem idempotent (old : Option Entry) (entry : Entry) : -- A second optional execution cannot change the first result.
    register (register old entry true).1 entry true = register old entry true := by -- Compare both the entry and success result.
  cases old <;> rfl -- Both possible initial states settle after one request.

end PgIndexName -- Named entries keep their first table and definition even after a competing publication.
