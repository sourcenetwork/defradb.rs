/-!
A client preserves exact integers. Peers retain the old ordering for
untyped votes, including a vote recovered from a whole document.

Rust: crates/building-blocks/document/src/encoding_cbor.rs
`cbor_to_normal_value`, `normal_value_to_cbor`, `cbor_to_register_value`
Rust: crates/building-blocks/crdt/src/stored.rs
`Part::materialize_for`
Rust: crates/building-blocks/crdt/src/field/lww.rs
`LwwField::materialize`
Rust: crates/database/db/src/merge/merge_handler/field_state.rs
`DbMergeHandler::reseed_from_document`
-/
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

-- Two peers compare stored bytes to break a tie. Without a declared type,
-- a null first item must still use the old vote, not the client encoding.
def register (legacy client : List Item → List Nat) (items : List Item) := -- two possible encodings
  match items with
  | .absent :: _ => legacy items                     -- no first reading to identify the type
  | _ => client items                                 -- other lists keep the shared encoding

-- A seed starts with decoded field values, not the original block bytes.
inductive Source where
  | wholeLww                                          -- a pre-part-ID LWW document
  | part                                              -- a typed field with its own encoding
  | other                                             -- no LWW vote to restore

def reseed (source : Source) (legacy client : List Item → List Nat)
    (values : List (Option Int)) : List Nat :=
  let items := values.map encode                       -- reconstruct the local list
  match source, values with
  | .wholeLww, none :: _ => legacy items               -- preserve the older JSON vote
  | _, _ => client items                               -- no change for a typed part

-- With or without a held register, the reconstructed vote must compare
-- exactly as a directly replayed block would against any incoming bytes.
theorem sameVote (old new : List Item → List Nat) (items : List Item)
    (other : List Nat) :
    (other < reseed .wholeLww old new (items.map decode)) ↔
      (other < register old new items) := by
  cases items with                                    -- the first reading decides the spelling
  | nil => exact Iff.rfl                              -- no leading hole
  | cons first rest =>
    cases first <;> simp only [List.map_cons, decode, reseed, encode, register, exact]

-- The same null-first list from a typed part must retain its own bytes.
theorem partVote (old new : List Item → List Nat) (items : List Item) :
    reseed .part old new (items.map decode) = new items := by
  change new ((items.map decode).map encode) = new items
  rw [exact]                                          -- the client round trip is lossless

end NullableCborInteger
