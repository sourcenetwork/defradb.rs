-- Rust: crates/building-blocks/crdt/src/field/text.rs, TextField op, named_op,
-- apply, block_data and diff. Unsupported sets fail before they can look like
-- replacements with empty text; explicit clears are distinct from strings.
namespace TextInput -- Model the three kinds of caller payloads.

inductive Payload where -- Optional strings use the same cases as ordinary ones.
  | text (s : String) -- Present string, including an empty one.
  | clear -- Explicit null.
  | other -- A non-string value that is not null.

def checked : Payload → Option (Option String) -- Outer none means refusal.
  | .text s => some (some s) -- Keep every character.
  | .clear => some none -- No string survives a clear.
  | .other => none -- Never produce a replacement for a number or Boolean.

-- A rejected set can produce neither an applied value nor an edit payload.
theorem refuse (emit : Option String → String) : (checked .other).map emit = none := rfl -- Mapping stops at refusal.

-- A valid set carries its original string through the check.
theorem keep (s : String) : checked (.text s) = some (some s) := rfl -- No coercion.

-- Empty strings remain different from an explicit clear.
theorem clear : checked (.text "") ≠ checked .clear := by -- Different inner tags distinguish them.
  intro h -- Suppose the results were equal.
  exact Option.noConfusion (Option.some.inj h) -- A present string cannot equal no string.

end TextInput -- Native field tests also read back actual edit blocks.
