-- Rust: crates/foundation/schema/src/index.rs, IndexDescription::as_unique,
-- normalized and resolved_unique. A normalized ordered kind is authoritative;
-- the builder must not leave its unique flag behind.
namespace OrderedUnique -- Model both sources of ordered uniqueness.

inductive Kind where -- Non-ordered kinds never carry ordered uniqueness.
  | legacy -- Only the compatibility flag exists.
  | ordered (flag : Bool) -- The ordered configuration controls uniqueness.
  | other -- Vector or full-text index.

abbrev Description := Kind × Bool -- Kind and compatibility flag.

def normalize : Description → Description -- Synchronize both representations.
  | (.legacy, f) => (.ordered f, f) -- Materialize an ordered kind.
  | (.ordered f, _) => (.ordered f, f) -- Use the authoritative flag.
  | (.other, _) => (.other, false) -- Non-ordered indexes have no uniqueness.

def request : Description → Description -- Apply the builder request.
  | (.legacy, _) => (.legacy, true) -- Preserve the legacy shape.
  | (.ordered _, _) => (.ordered true, true) -- Update both flags.
  | (.other, _) => (.other, false) -- Ignore the unsupported request.

-- Normalizing before or after the request gives exactly the same result.
theorem order (k : Kind) (f : Bool) : normalize (request (k, f)) = request (normalize (k, f)) := by -- Check every representation.
  cases k <;> rfl -- Each side resolves to the same pair.

-- Repeated uniqueness requests do not change a previously updated description.
theorem repeatRequest (k : Kind) (f : Bool) : request (request (k, f)) = request (k, f) := by -- Applying twice is harmless.
  cases k <;> rfl -- Each branch is stable after one request.

-- An ordered configuration becomes unique even when the previous flags disagreed.
theorem ordered (k f : Bool) : request (.ordered k, f) = (.ordered true, true) := rfl -- Both flags are set.

end OrderedUnique -- Native builder tests also check the preserved kind and fields.
