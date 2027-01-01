-- A proof register travels with its winning block. A lens can show a different
-- value, but cannot certify it. Only an ordered write can replace the part.
-- Rust: crates/database/db/src/collection/value.rs prepare_document_value and
-- proof_parts, and crates/database/db/src/definition/migration/helpers.rs
-- changes_block_state.
namespace ProofPartCarry

-- Keep the whole part together, not just its materialized value.
structure Part where
  bytes : List UInt8 -- Exact stored payload.
  priority : Nat -- The winning block's height.
  digest : List UInt8 -- The winning block's identity.

-- A fresh winner takes precedence; otherwise consult the untouched input.
def put (old fresh : Option Part) (nil : Bool) : Option (Option Part) :=
  match fresh, old with
  | some p, _ => some (some p) -- A real write wins.
  | none, some p => some (some p) -- No projection can consume this part.
  | none, none => if nil then some none else none -- Missing evidence is an error.

-- Even a null projection cannot erase the previous winner.
theorem carry (p : Part) (nil : Bool) : put (some p) none nil = some (some p) := rfl

-- A fresh winner is never hidden by the carry.
theorem replace (old : Option Part) (p : Part) (nil : Bool) :
    put old (some p) nil = some (some p) := by cases old <;> rfl

-- Without either winner only absence can be stored.
theorem missing : put none none false = none ∧ put none none true = some none := ⟨rfl, rfl⟩

-- If a changed lens is not cached, the next read still applies it.
theorem lens_visible (stored projected : Nat) (changed : stored ≠ projected) :
    (if stored = projected then stored else projected) = projected := if_neg changed

-- A stored part and the field it belongs to. The part ID it was stored under is
-- left out: another schema version gives the field another one.
structure Named where
  field : String -- The field's name, the same in every version.
  part : Part -- Its stored winner.

-- Find a field's part among the stored ones by its name.
def find (stored : List Named) (field : String) : Option Part :=
  (stored.find? (fun entry => entry.field == field)).map Named.part

-- The part stored first under a name is found by that name, whatever ID any
-- schema version gives the field.
theorem found_by_name (entry : Named) (rest : List Named) :
    find (entry :: rest) entry.field = some entry.part := by
  simp [find]

-- So a write that names only other fields keeps that part.
theorem sibling_keeps (entry : Named) (rest : List Named) (nil : Bool) :
    put (find (entry :: rest) entry.field) none nil = some (some entry.part) := by
  rw [found_by_name]; rfl

end ProofPartCarry
