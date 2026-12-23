/-!
# BlockNoOwner: the statement that a document has no owner, in its first block

The story, in plain words. A block is a small map: its content, an optional
link to its signature, and, since a node in Vera mode writes it, an optional
statement that the document the block creates has no owner. The statement is
the entry `noOwner: true`. A block that does not make the statement has no
such entry at all, so its bytes are the ones it always had (and the ones Go
writes). `noOwner: false` is never written and is refused when read, so each
block has exactly one encoding.

A signature is made over the block's bytes without its signature link. The
statement is among those bytes. So nobody can add the statement to a signed
block, or take it away, without the signature failing to verify; and because
a block's identifier is the hash of all its bytes, the changed block is a
different block of a different document anyway.

What must never happen: two different blocks with the same bytes; a block
that reads back as another; a signature that still verifies after the
statement was added or removed.

Rust anchors: `Block::no_owner`, `is_unstated` and `deserialize_no_owner` in
`crates/foundation/defra-core/src/block.rs`; `write_block` in
`crates/foundation/defra-core/src/block_encode.rs`; `verify_signature_bytes`
in `crates/database/db/src/block/verify.rs`.
-/

namespace BlockNoOwner

-- A block, as far as the statement matters.
structure Block where
  -- Everything else the block holds, as one opaque number.
  content : Nat
  -- The link to the block's signature, when it is signed.
  signature : Option Nat
  -- Whether the block states that its document has no owner.
  noOwner : Bool
deriving DecidableEq, Repr

-- One entry of the encoded map.
inductive Entry where
  -- The block's content.
  | content (value : Nat)
  -- The statement, which is only ever `noOwner: true`.
  | noOwner
  -- The link to the signature.
  | signature (link : Nat)
deriving DecidableEq, Repr

-- The entries a block is written as, in their canonical order: content,
-- then the statement only when it is made, then the signature link only
-- when there is one.
def encode (block : Block) : List Entry :=
  [.content block.content]
    ++ (if block.noOwner then [.noOwner] else [])
    ++ (match block.signature with
        | some link => [.signature link]
        | none => [])

-- Reading the entries back. Anything but the four shapes `encode` writes is
-- refused.
def decode : List Entry → Option Block
  | [.content value] => some ⟨value, none, false⟩
  | [.content value, .noOwner] => some ⟨value, none, true⟩
  | [.content value, .signature link] => some ⟨value, some link, false⟩
  | [.content value, .noOwner, .signature link] => some ⟨value, some link, true⟩
  | _ => none

-- The bytes a signature is made over: the block without its signature link.
def signedBytes (block : Block) : List Entry :=
  encode { block with signature := none }

-- A signature, modelled as the bytes it was made over.
def sign (block : Block) : List Entry := signedBytes block

-- A signature verifies for a block exactly when it was made over that
-- block's signed bytes.
def verifies (block : Block) (signature : List Entry) : Bool :=
  decide (signedBytes block = signature)

-- The same block with the statement flipped: added where it was missing,
-- removed where it was made.
def flipped (block : Block) : Block :=
  { block with noOwner := !block.noOwner }

-- A block reads back as itself.
theorem round_trip (block : Block) : decode (encode block) = some block := by
  cases block with
  | mk content signature noOwner =>
    cases signature <;> cases noOwner <;> rfl

-- Two blocks with the same bytes are the same block, so each block has one
-- encoding and the statement always shows in the bytes.
theorem encode_injective (left right : Block) (same : encode left = encode right) :
    left = right := by
  have read : decode (encode left) = decode (encode right) := by rw [same]
  rw [round_trip, round_trip] at read
  exact Option.some.inj read

-- A block that does not make the statement has no entry for it: its bytes
-- are its content and its signature link, as before the statement existed.
theorem unstated_keeps_its_bytes (content : Nat) (signature : Option Nat) :
    encode ⟨content, signature, false⟩ =
      [.content content] ++ (match signature with
        | some link => [.signature link]
        | none => []) := by
  cases signature <;> rfl

-- The statement is part of what is signed: flipping it changes the signed
-- bytes.
theorem statement_is_signed (block : Block) :
    signedBytes (flipped block) ≠ signedBytes block := by
  cases block with
  | mk content signature noOwner =>
    cases noOwner <;> simp [signedBytes, flipped, encode]

-- A signature made over a block verifies for it.
theorem own_signature_verifies (block : Block) :
    verifies block (sign block) = true := by
  simp [verifies, sign]

-- A signature made over a block does not verify once the statement was
-- added to the block or removed from it.
theorem altered_statement_fails (block : Block) :
    verifies (flipped block) (sign block) = false := by
  simp [verifies, sign, statement_is_signed]

-- RED, the bug the signature guards against: were the statement left out of
-- the signed bytes, a signature would still verify after it was flipped.
def signedBytesWithoutStatement (block : Block) : List Entry :=
  [.content block.content]

-- With the statement left out of the signed bytes, flipping it goes
-- unnoticed.
theorem red_unsigned_statement_goes_unnoticed (block : Block) :
    signedBytesWithoutStatement (flipped block) = signedBytesWithoutStatement block := rfl

end BlockNoOwner
