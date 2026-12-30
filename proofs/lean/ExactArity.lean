-- Rust: crates/engine/storage/src/index/eq_iterator.rs, build_indexed_fields.
-- Exact reads must not use zip's shorter input to silently shorten a key.
namespace ExactArity -- Count the fields that reach encoding.

def build (fields values : List Nat) : Option (List (Nat × Nat)) := -- Pair each description with its value.
  if fields.length = values.length then some (fields.zip values) else none -- Reject either mismatch first.

-- Every successful build preserves both complete tuples.
theorem complete (fields values : List Nat) (h : fields.length = values.length) : -- The lengths agree.
    build fields values = some (fields.zip values) ∧ (fields.zip values).length = values.length := by -- No field is lost.
  simp [build, h] -- The minimum is the shared length.

-- Neither a partial key nor an extra value reaches exact encoding.
theorem refused (fields values : List Nat) (h : fields.length ≠ values.length) : -- Any mismatch, including zero values.
    build fields values = none := by -- There is no key to probe.
  exact if_neg h -- The arity guard fails before pairing.

end ExactArity -- Prefix scans are a separate API.
