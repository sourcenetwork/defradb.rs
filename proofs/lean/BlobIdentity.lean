/-!
# BlobIdentity — a Blob's identity is `{hash, size}` alone, whatever form its
# bytes are kept in

The story, in plain words. A `Blob` field's value has two things: its content
identity — the BLAKE3 hash of every byte, and the byte count — and a body, which
says where the bytes are: inline in the field's block, behind a piece list's
root, or nowhere at all (the identity alone, which is all a block names). Two
values of the same bytes are one value even when one is inline and the other is
cut into pieces: the pair `{hash, size}` is the whole of what names a value.

Who acts: the writer, which makes a value from bytes (`BlobValue::inline`) or
from an identity a peer sent (`BlobValue::with_body`); the reader, which turns
a field's CBOR map into a value and a value into the JSON `{hash size bytes}` a
query answers (`blob_to_json`); a peer, which reads the `{hash, size}` a
document's identity carries (`BlobValue::to_identity_cbor`); and the filter,
which compares a value's identity and never its bytes.

What must never happen:

* a value's identity depending on the form its bytes are stored in, so the
  same bytes read back as another pair after a field's piece sizes cut them;
* two values of one identity that are not one value (`PartialEq` and `Hash` on
  `BlobValue` are by the identity alone);
* a JSON answer whose `hash` or `size` says something other than the identity,
  so a client comparing identities compares something else;
* a filter on a `Blob` field matching a document by anything but its identity
  pair — its bytes, or its form.

Rust anchors: `crates/foundation/defra-core/src/blob.rs` `BlobValue`,
`BlobBody`, `BlobValue::inline`, `BlobValue::with_body`, `BlobValue::from_value`,
`BlobValue::id`, `BlobValue::body`, `BlobValue::identity_only`,
`BlobValue::inline_bytes`, `BlobValue::pieces_root`, `BlobValue::size`,
`BlobValue::is_empty`, `BlobValue::to_identity_cbor`,
`BlobValue::identity_value`, `BlobValue::identity_fields`, `IdentityFields`;
`crates/foundation/pieces/src/value_id.rs` `ValueId`, `ValueId::of`,
`ValueId::hash`, `ValueId::size`, `ValueId::is_empty`, `ValueId::to_cid`,
`ValueId::from_cid`; `crates/building-blocks/document/src/encoding.rs`
`blob_to_json`, `base64_encode`, `base64_decode`;
`crates/engine/query/src/document/mapping.rs` `BlobRead`.

Correspondence note: the model counts a hash as a list of bytes and a value's
bytes as a list of naturals, where the code has `[u8; 32]` and `Vec<u8>`. It
never computes BLAKE3: the hash of bytes is a function the code calls, so the
model states what the code does with an identity once it has one, and takes
"these bytes hash to this identity" as the check `accepts` on a value a peer
sent — which is `BlobValue::with_body`, the one place the code compares bytes
to the identity they claim.

Correspondence note: the model's `jsonIdentityKeys` and `jsonKeys` name the
entries `blob_to_json` builds and leave out the base64 text, which is a function
of the inline bytes alone and is pinned by
`crates/building-blocks/document/tests/` and the `blob::read` testo tests rather
than by this model.

Correspondence note: the model's `identityMatches` is the comparison a filter
on a `Blob` field makes (`defra.blob.filter.eq`): identity pair equality. That
the operators which would read bytes as text are refused
(`_like is not supported on a Blob field.`) is a type-level property of
`BlobOperatorBlock`, pinned by the `blob::filter` testo tests.
-/

namespace BlobIdentity

/-! ## 1. What a value is -/

/-- The identity of a value's bytes: the BLAKE3 hash and the byte count. The
    crate's `crates/foundation/pieces/src/value_id.rs` `ValueId`. -/
structure Id where
  /-- The 32 bytes of the value's BLAKE3 hash, as the record keeps them. -/
  hash : List Nat
  /-- How many bytes the value holds. -/
  size : Nat
  deriving DecidableEq, Repr

/-- Where a value's bytes are. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobBody`. -/
inductive Body where
  /-- Every byte, stored beside the document. `BlobBody::Inline`. -/
  | inline (bytes : List Nat)
  /-- The root of the value's piece list. `BlobBody::Pieces`. -/
  | pieces (root : Nat)
  /-- The identity alone, all a block carries. `BlobBody::Identity`. -/
  | identity
  deriving DecidableEq, Repr

/-- A value: its identity and the form its bytes take. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue`. -/
structure Blob where
  id : Id
  body : Body
  deriving Repr

/-- The value of `bytes`: their own identity, stored inline. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue::inline` — the hash
    is `ValueId::of bytes`, which the model takes as given. -/
def inline (bytes : List Nat) (hashOf : List Nat → List Nat) : Blob :=
  { id := { hash := hashOf bytes, size := bytes.length }, body := Body.inline bytes }

/-- The same value by its identity alone, with no claim about where its bytes
    are. The crate's `crates/foundation/defra-core/src/blob.rs`
    `BlobValue::identity_only`. -/
def Blob.identityOnly (b : Blob) : Blob := { b with body := Body.identity }

/-- The identity pair a document's identity carries for the field. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue::identity_fields` —
    `{hash, size}` and nothing else. -/
def Blob.pair (b : Blob) : List Nat × Nat := (b.id.hash, b.id.size)

/-- The byte length of the whole value. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue::size`. -/
def Blob.size (b : Blob) : Nat := b.id.size

/-- True only for the value of no bytes. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue::is_empty` and
    `crates/foundation/pieces/src/value_id.rs` `ValueId::is_empty`. -/
def Blob.isEmpty (b : Blob) : Bool := b.id.size == 0

/-- The bytes themselves, when the value is stored inline and not otherwise.
    The crate's `crates/foundation/defra-core/src/blob.rs`
    `BlobValue::inline_bytes`. -/
def Blob.inlineBytes (b : Blob) : Option (List Nat) :=
  match b.body with
  | Body.inline bytes => some bytes
  | Body.pieces _ => none
  | Body.identity => none

/-- The root of the value's piece list, when the value is cut and not
    otherwise. The crate's `crates/foundation/defra-core/src/blob.rs`
    `BlobValue::pieces_root`. -/
def Blob.piecesRoot (b : Blob) : Option Nat :=
  match b.body with
  | Body.pieces root => some root
  | Body.inline _ => none
  | Body.identity => none

/-! ## 2. One of the value in every form -/

/-- Two values are one value by their identity alone, which is
    `BlobValue`'s own `PartialEq` and `Hash`. -/
def sameValue (a b : Blob) : Prop := a.id = b.id

/-- The identity pair is the whole of an identity: two values have the same
    pair exactly when they are the same value. -/
theorem same_value_iff_same_pair (a b : Blob) :
    sameValue a b ↔ a.pair = b.pair := by
  -- An identity is its two fields, so the pairs agree exactly when the
  -- identities do.
  constructor
  · -- The same value has one pair by definition.
    intro h
    unfold Blob.pair
    rw [h]
  · -- The same pair is the same value, field by field.
    intro h
    rcases a with ⟨⟨ha, sa⟩, _⟩
    rcases b with ⟨⟨hb, sb⟩, _⟩
    simp only [Blob.pair, Prod.mk.injEq] at h
    unfold sameValue
    simp only [Id.mk.injEq]
    exact ⟨h.1, h.2⟩

/-- The same value in two forms is one value: inline, cut and identity-only
    differ in their body and not in what names them. -/
theorem one_value_whatever_the_form (b : Blob) (body : Body) :
    sameValue b { b with body := body } := rfl

/-- Taking a value's identity alone leaves its identity alone, however often it
    is taken: a block that carries `{hash, size}` names the value every time. -/
theorem identity_only_is_idempotent (b : Blob) :
    b.identityOnly.identityOnly = b.identityOnly := rfl

/-- Taking a value's identity alone leaves the pair a document commits to
    untouched, which is the whole point of carrying `{hash, size}` there
    (`defra.blob.doc_id`). -/
theorem identity_only_keeps_the_pair (b : Blob) :
    b.identityOnly.pair = b.pair := rfl

/-- Taking a value's identity alone drops no bytes of a value stored inline:
    the bytes are still the body's and the identity is still the identity. -/
theorem identity_only_keeps_the_size_and_id (b : Blob) :
    b.identityOnly.id = b.id ∧ b.identityOnly.size = b.size := ⟨rfl, rfl⟩

/-- The value of no bytes is the one whose size is zero, whichever form its
    body takes: an empty inline value, an empty identity. -/
theorem is_empty_iff_size_zero (b : Blob) : b.isEmpty = true ↔ b.size = 0 := by
  -- `isEmpty` is the size compared to zero.
  unfold Blob.isEmpty Blob.size
  exact beq_iff_eq

/-! ## 3. A value a peer sent is the bytes it claims -/

/-- Whether `body` may be attached to the identity `id`: inline bytes must have
    the identity's length and hash to it, while a piece root and the identity
    alone name no bytes to compare. This is `BlobValue::with_body`, whose
    `BlobValueError::SizeMismatch` and `BlobValueError::HashMismatch` are the
    two halves. -/
def accepts (hashOf : List Nat → List Nat) (id : Id) (body : Body) : Bool :=
  match body with
  | Body.inline bytes => decide (bytes.length = id.size ∧ hashOf bytes = id.hash)
  | Body.pieces _ => true
  | Body.identity => true

/-- The value `id` names in the form `body` holds it, or nothing when the two
    disagree. The crate's `crates/foundation/defra-core/src/blob.rs`
    `BlobValue::with_body`. -/
def withBody (hashOf : List Nat → List Nat) (id : Id) (body : Body) : Option Blob :=
  if accepts hashOf id body then some { id := id, body := body } else none

/-- A value taken from a peer's block holds the identity it was given: the
    check never moves the identity it accepted. -/
theorem with_body_holds_the_id (hashOf : List Nat → List Nat) (id : Id) (body : Body)
    (b : Blob) (h : withBody hashOf id body = some b) : b.id = id := by
  -- The only value `withBody` hands back is one carrying the given identity.
  unfold withBody at h
  split at h
  · cases h
    rfl
  · cases h

/-- Inline bytes a peer sent are the bytes the identity names, so no value
    stored inline claims one identity and holds another. -/
theorem inline_bytes_hash_to_their_id (hashOf : List Nat → List Nat) (id : Id)
    (bytes : List Nat) (b : Blob)
    (h : withBody hashOf id (Body.inline bytes) = some b) :
    bytes.length = id.size ∧ hashOf bytes = id.hash := by
  -- The inline branch accepted only after both checks held.
  unfold withBody at h
  split at h
  · cases h
    unfold accepts at *
    exact of_decide_eq_true ‹decide (bytes.length = id.size ∧ hashOf bytes = id.hash) = true›
  · cases h

/-- A value the node made from bytes is accepted by the check its own bytes
    make: what the node wrote is never a value the reader refuses. -/
theorem inline_is_accepted (hashOf : List Nat → List Nat) (bytes : List Nat) :
    accepts hashOf (inline bytes hashOf).id (Body.inline bytes) = true := by
  -- Both checks are the identity `inline` just computed from the same bytes.
  unfold accepts inline
  simp

/-! ## 4. What a query answers and what a filter compares -/

/-- The entries of the JSON object `blob_to_json` answers: `hash` and `size`
    from the identity, and `bytes` only when the value is stored inline. The
    crate's `crates/building-blocks/document/src/encoding.rs` `blob_to_json`. -/
def jsonIdentityKeys (_b : Blob) : List String := ["hash", "size"]

/-- The keys `blob_to_json` adds: the identity's two, and `bytes` for an inline
    value alone. -/
def jsonKeys (b : Blob) : List String :=
  jsonIdentityKeys b ++
    match b.body with
    | Body.inline _ => ["bytes"]
    | Body.pieces _ => []
    | Body.identity => []

/-- Two values of one identity answer the same `hash` and `size`, whatever form
    their bytes are kept in, so a client comparing identities compares one
    pair (`defra.blob.read`). -/
theorem json_identity_is_the_pair (a b : Blob) (h : sameValue a b) :
    a.pair = b.pair ∧ jsonIdentityKeys a = jsonIdentityKeys b := by
  -- The identity entries are the pair and the same two key names.
  exact ⟨(same_value_iff_same_pair a b).mp h, rfl⟩

/-- The `bytes` entry is answered for an inline value and never for one kept
    elsewhere, so a client that did not ask for a value's form learns none
    (`defra.blob.filter.other_field`). -/
theorem bytes_entry_iff_inline (b : Blob) :
    ("bytes" ∈ jsonKeys b) ↔ (∃ bytes, b.body = Body.inline bytes) := by
  -- The list carries `bytes` exactly in the inline branch.
  unfold jsonKeys jsonIdentityKeys
  cases b.body with
  | inline bytes => simp
  | pieces root => simp
  | identity => simp

def identityMatches (b : Blob) (q : Id) : Bool := decide (b.pair = (q.hash, q.size))

/-- A filter matches exactly the documents whose value is the one the filter
    names — the same identity, so the same value — and never one that holds
    other bytes or the same hash at another length. -/
theorem matches_iff_same_value (b : Blob) (q : Id) :
    identityMatches b q = true ↔ sameValue b { id := q, body := Body.identity } := by
  -- Both sides say the identity is the same one: the filter compares the pair
  -- and the pair is the whole of the identity.
  unfold identityMatches sameValue Blob.pair
  rw [decide_eq_true_iff]
  rcases b with ⟨id, body⟩
  rcases id with ⟨hash, size⟩
  rcases q with ⟨qhash, qsize⟩
  simp only [Id.mk.injEq, Prod.mk.injEq]

/-- A filter naming a hash at another length matches no value of the identity
    it names: the length is part of the identity, so one hash's values at two
    lengths are two values (`defra.blob.filter.eq`). -/
theorem another_length_matches_nothing (q : Id) (size : Nat) (h : size ≠ q.size) :
    identityMatches { id := q, body := Body.identity } { q with size := size } = false := by
  -- The pairs disagree on the length, so the comparison answers no.
  unfold identityMatches
  refine decide_eq_false ?_
  intro hsame
  simp only [Blob.pair, Prod.mk.injEq] at hsame
  exact h hsame.2.symm

end BlobIdentity

#print axioms BlobIdentity.same_value_iff_same_pair
#print axioms BlobIdentity.one_value_whatever_the_form
#print axioms BlobIdentity.identity_only_is_idempotent
#print axioms BlobIdentity.identity_only_keeps_the_pair
#print axioms BlobIdentity.identity_only_keeps_the_size_and_id
#print axioms BlobIdentity.is_empty_iff_size_zero
#print axioms BlobIdentity.with_body_holds_the_id
#print axioms BlobIdentity.inline_bytes_hash_to_their_id
#print axioms BlobIdentity.inline_is_accepted
#print axioms BlobIdentity.json_identity_is_the_pair
#print axioms BlobIdentity.bytes_entry_iff_inline
#print axioms BlobIdentity.matches_iff_same_value
#print axioms BlobIdentity.another_length_matches_nothing
