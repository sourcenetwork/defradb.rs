-- Rust: crates/building-blocks/crdt/src/field/text.rs, TextField::encode,
-- decode and block_data. CBOR null has no edit payload; even an empty string
-- uses edits. Omitting an initial null is a block policy, not a codec rule.
namespace TextNull -- Distinguish no value from every actual string.

inductive Wire where -- The two supported representations.
  | marker -- A CBOR null byte.
  | edits (s : String) -- The text obtained by replaying edits from empty.

def encode : Option String → Wire -- Encode every value, including null.
  | none => .marker -- Null uses its own representation.
  | some s => .edits s -- No special case for the empty string.

def decode : Wire → Option String -- Interpret a first block.
  | .marker => none -- Null remains distinct.
  | .edits s => some s -- Restore the text.

def block (explicit : Bool) (s : Option String) : Option Wire := -- A separate decision to publish a block.
  if explicit || s.isSome then some (encode s) else none -- Only an implicit null is omitted.

-- All strings and null survive the value codec.
theorem roundtrip (s : Option String) : decode (encode s) = s := by -- Split on presence, not length.
  cases s <;> rfl -- Each wire tag has its own inverse.

-- No string, in particular not empty text, uses the null marker.
theorem distinct (s : String) : encode (some s) ≠ encode none := by -- Compare constructors.
  intro h -- Suppose the tags were equal.
  cases h -- Different tags cannot be equal.

-- Omitting a block is different from explicitly clearing the field.
theorem omission : block false none = none ∧ block true none = some .marker := by -- Evaluate both writes.
  exact ⟨rfl, rfl⟩ -- Only the second writes a marker.

end TextNull -- The native codec test checks the concrete byte.
