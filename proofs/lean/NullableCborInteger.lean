-- Rust: crates/building-blocks/document/src/encoding_cbor.rs cbor_to_normal_value, normal_value_to_cbor
-- Rust: crates/building-blocks/crdt/src/stored.rs Part::materialize_for
namespace NullableCborInteger

-- A caller decodes a list with an absent first reading. A missing reading
-- must not make the following integer pass through a floating point number.
-- Model each item on the wire separately so order and holes both matter.
inductive Item where
  | absent                                       -- a CBOR null
  | integer (n : Int)                            -- an exact CBOR integer

def encode : Option Int → Item
  | none => .absent                              -- keep the hole
  | some n => .integer n                         -- do not round a present reading

def decode : Item → Option Int
  | .absent => none                              -- no reading at this position
  | .integer n => some n                         -- keep all the digits

-- A second encoding preserves the entire list, including repeated leading holes.
theorem exact (items : List Item) : (items.map decode).map encode = items := by
  induction items with                           -- expose one original wire item
  | nil => rfl                                   -- no item can change
  | cons first tail ih =>                        -- the remaining readings already agree
    cases first <;> simp only [List.map_cons, encode, decode, ih] -- null or integer

-- When the schema specifies float readings, decode the very same integer
-- list with the field's conversion. Its missing readings still have no value.
theorem declared (items : List (Option Int)) (convert : Int → Float) :
    ((items.map encode).map decode).map (Option.map convert) =
    items.map (Option.map convert) := by
  induction items with                                 -- follow the stored order
  | nil => rfl                                         -- an empty array stays empty
  | cons first rest ih =>                              -- each item is projected separately
    cases first <;> simp only [List.map_cons, encode, decode, ih] -- no conversion for a missing item

end NullableCborInteger
