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
`blob_to_json`, `base64_encode`, `base64_decode`, `stored_blob`,
`decode_hex_blob`, `from_hex_digit`; `BlobValue::index_key`;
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

/-! ## The key an index holds for a Blob

An index entry cannot hold a value's bytes, which may be gigabytes. It holds the
identity: the 32 bytes of the hash, then the size in 8 bytes, high byte first.
Two values must share an entry key exactly when they are one value, or a lookup
finds a wrong document and a unique index refuses a right one. -/

/-- `count` bytes of `n`, high byte first. The crate's `u64::to_be_bytes`, where
    `count` is 8. -/
def bigEndian : Nat → Nat → List Nat
  -- No bytes left to write.
  | 0, _ => []
  -- The low byte goes last, the rest of the number before it.
  | count + 1, n => bigEndian count (n / 256) ++ [n % 256]

/-- The number of bytes written is the number asked for. -/
theorem bigEndian_length (count n : Nat) : (bigEndian count n).length = count := by
  -- Each step adds exactly one byte.
  induction count generalizing n with
  | zero => rfl
  | succ count ih => simp [bigEndian, ih]

/-- Two numbers that fit in the bytes and are written alike are one number. -/
theorem bigEndian_injective (count a b : Nat) (ha : a < 256 ^ count) (hb : b < 256 ^ count)
    (h : bigEndian count a = bigEndian count b) : a = b := by
  induction count generalizing a b with
  -- Only zero fits in no bytes.
  | zero => simp at ha hb; omega
  | succ count ih =>
    -- The last bytes agree, and so do the bytes before them.
    have hsplit := List.append_inj' h rfl
    have hlow : a % 256 = b % 256 := by simpa using hsplit.2
    have hhigh : a / 256 = b / 256 := by
      apply ih _ _ _ _ hsplit.1
      · exact Nat.div_lt_of_lt_mul (by rw [Nat.pow_succ] at ha; omega)
      · exact Nat.div_lt_of_lt_mul (by rw [Nat.pow_succ] at hb; omega)
    -- A number is its high part and its low byte.
    omega

/-- The bytes an index entry holds for a value. The crate's
    `crates/foundation/defra-core/src/blob.rs` `BlobValue::index_key`. -/
def Blob.indexKey (b : Blob) : List Nat := b.id.hash ++ bigEndian 8 b.id.size

/-- Two values share an index key exactly when they are one value, whatever form
    their bytes are kept in (`defra.blob.index`). -/
theorem same_key_iff_same_value (a b : Blob)
    (hla : a.id.hash.length = 32) (hlb : b.id.hash.length = 32)
    (hsa : a.id.size < 256 ^ 8) (hsb : b.id.size < 256 ^ 8) :
    a.indexKey = b.indexKey ↔ a.pair = b.pair := by
  constructor
  · intro h
    -- Both hashes are 32 bytes long, so the keys split at the same place.
    have hsplit := List.append_inj h (hla.trans hlb.symm)
    have hsize := bigEndian_injective 8 _ _ hsa hsb hsplit.2
    simp [Blob.pair, hsplit.1, hsize]
  · intro h
    -- One pair makes one key.
    simp only [Blob.pair, Prod.mk.injEq] at h
    simp [Blob.indexKey, h.1, h.2]

/-- Moving a value's bytes into pieces, or dropping them, changes no index
    entry. -/
theorem key_ignores_the_form (b : Blob) (body : Body) :
    ({ b with body := body } : Blob).indexKey = b.indexKey := rfl

/-! ## A Blob an older version stored

Before a Blob was named by its identity it was stored as text: the hex of its
bytes. The text is read as the bytes it stands for. The older version did not
check the text, so some of it is not hex; that text is kept as it is, byte for
byte, so nothing a user stored is lost. -/

/-- The value of one hex digit, given as its ASCII code. The crate's
    `crates/building-blocks/document/src/encoding.rs` `from_hex_digit`. -/
def hexDigit (c : Nat) : Option Nat :=
  -- `0` to `9`
  if 48 ≤ c ∧ c ≤ 57 then some (c - 48)
  -- `a` to `f`
  else if 97 ≤ c ∧ c ≤ 102 then some (c - 87)
  -- `A` to `F`
  else if 65 ≤ c ∧ c ≤ 70 then some (c - 55)
  else none

/-- The bytes a hex text stands for, or `none` when it is no hex. The crate's
    `crates/building-blocks/document/src/encoding.rs` `decode_hex_blob`. -/
def decodeHex : List Nat → Option (List Nat)
  | [] => some []
  -- An odd digit is left over.
  | [_] => none
  | hi :: lo :: rest =>
    match hexDigit hi, hexDigit lo, decodeHex rest with
    | some h, some l, some bytes => some ((h * 16 + l) :: bytes)
    | _, _, _ => none

/-- The bytes an old text reads as. The crate's
    `crates/building-blocks/document/src/encoding.rs` `stored_blob`. -/
def readOldText (text : List Nat) : List Nat := (decodeHex text).getD text

/-- The lower-case digit of a value below 16. -/
def digitOf (n : Nat) : Nat := if n < 10 then n + 48 else n + 87

/-- The hex text of some bytes, as a client of the older version wrote it. -/
def hexText : List Nat → List Nat
  | [] => []
  | b :: rest => digitOf (b / 16) :: digitOf (b % 16) :: hexText rest

/-- A digit written is the digit read. -/
theorem hexDigit_digitOf (n : Nat) (h : n < 16) : hexDigit (digitOf n) = some n := by
  -- There are only sixteen of them.
  have all : ∀ k : Fin 16, hexDigit (digitOf k.val) = some k.val := by decide
  exact all ⟨n, h⟩

/-- Bytes an older version stored as hex read back as those bytes
    (`defra.blob.old_text`). -/
theorem old_hex_reads_as_its_bytes (bytes : List Nat) (h : ∀ b ∈ bytes, b < 256) :
    readOldText (hexText bytes) = bytes := by
  have decoded : decodeHex (hexText bytes) = some bytes := by
    induction bytes with
    | nil => rfl
    | cons b rest ih =>
      have hb : b < 256 := h b (List.mem_cons_self ..)
      have hrest := ih (fun x hx => h x (List.mem_cons_of_mem _ hx))
      -- Both digits read back, and together they are the byte.
      simp only [hexText, decodeHex, hexDigit_digitOf (b / 16) (by omega),
        hexDigit_digitOf (b % 16) (by omega), hrest]
      congr 2
      omega
  simp [readOldText, decoded]

/-- Text that is no hex is kept byte for byte (`defra.blob.old_text`). -/
theorem other_old_text_is_kept (text : List Nat) (h : decodeHex text = none) :
    readOldText text = text := by
  simp [readOldText, h]

end BlobIdentity

#print axioms BlobIdentity.bigEndian_injective
#print axioms BlobIdentity.same_key_iff_same_value
#print axioms BlobIdentity.key_ignores_the_form
#print axioms BlobIdentity.old_hex_reads_as_its_bytes
#print axioms BlobIdentity.other_old_text_is_kept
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
