import ViewBytes
import ViewCid

/-
# ViewGroupingId: the grouping ID's input names exactly one group

The story, in plain words. A view puts its outputs into input groups. Each group has a kind
and a key: a group of one source document keyed by its docID, a root, a host, a tuple of
hosts, `groupBy` values, the bytes a lens's `group` export returned, or the view's collection.
The group's header holds its kind and its key bytes, and its grouping ID is
`SHA-256(kind tag ‖ key bytes)`, with one tag byte per kind:

| Tag | Kind | Key bytes |
| 0x00 | Source document | the docID's 16 UUID bytes |
| 0x01 | Root | the root's 16 docID bytes |
| 0x02 | Host | the host's 16 docID bytes |
| 0x03 | Host tuple | per host, in query order: 0x01 and its 16 docID bytes, or 0x00 when missing |
| 0x04 | Group key | SHA-256 of the `groupBy` values, each in its typed, self-delimiting encoding |
| 0x05 | Lens function | SHA-256 of the `group` export's bytes |
| 0x06 | Collection | the binary bytes of the view's collection ID CID |

`groupBy` values and a lens's bytes can be any size: a long array, a JSON document, a blob.
Every version of a group has a header, every header is kept, and headers are synced, so a key
holding the values themselves would be stored and sent again with every version. So for those
two kinds the key is a hash of the values (`keyBytes`), always 32 bytes
(`keyBytes_hashed_length`); the values' own bytes (`rawKey`) are only what is hashed, and are
in no block.

What can go wrong: two different groups giving the same hash input. Then, however good the
hash, they share a grouping ID, and one group's view items, head key and position keys
overwrite the other's. The opposite goes wrong too: one group giving two inputs, so its
documents are split over two grouping IDs. What is proved here: two (kind, key) pairs give
the same input bytes exactly when they are the same group. The proof goes through the input
before any hashing (`rawInput`). A reader takes that apart again: the tag says the kind, and
the raw key's bytes read back to the key. One group never gets two grouping IDs, whatever the
hash (`groupingId_of_same`). Two groups share one only if the hash gives one digest to two
different rows of bytes that the proof names: the two raw keys, or the two inputs
(`groupingId_names_one_group`).

"The same group" needs care for `groupBy` values, because some values are written differently
in memory and count as one value: `0.0` and `-0.0`, every NaN (which no stored document holds,
as neither JSON nor DAG-CBOR carries one, but which the index encoding writes alike all the
same), one instant under two UTC offsets, and a value held in a field that can be empty or in one that cannot
(`NillableBool(Some(true))` and `Bool(true)`; an empty `NillableInt` and `Null`). The encoding
writes such values alike, and decoding gives one standard form of them. `norm` is that standard
form, and two group keys are the same group when their values are equal after `norm`.

SHA-256 is not modelled. It is a parameter `sha`. No hash of every row of bytes to 32 bytes is
free of collisions, so no theorem supposes that: each names the two pairs of rows that would
have to collide (`ViewBytes.Collide`). Finding such a pair is what nobody can do. The `groupBy` value
encoding is a parameter too, and what this proof needs of it is a hypothesis, the contract of
`crates/engine/storage/src/encoding/` and `crates/engine/storage/src/field_value.rs` for a
scalar, and proved from the scalars' for arrays and JSON in `ViewGroupValue.lean`: given
the field kind, a value of that kind is read back, in its standard form, whatever follows it;
and a value and its standard form are written alike. Nothing is assumed of a value the encoding
refuses: `ofKind` admits only values it writes. The bytes alone do not
say the kind: a `String` and a `Bytes` with the same contents encode alike, and the Rust
decoder tells them apart only by the `FieldKind` it is given. So the reader here takes a kind
too. Under one view definition each `groupBy` position reads one field, so its kind is fixed:
the definition's list of `groupBy` kinds (`kinds`) says how to read a group key, and a group
key is well-formed when each value has its position's kind (`Fits`). The theorems are for
well-formed groups.

Rust this stands for:
- `crates/foundation/defra-core/src/view_block/grouping.rs`: `GroupKind` and its
  `from_tag` (`kindTag`; `readKey`'s refusal of any other tag), `GroupKey` (whose `GroupBy`
  holds the values already written by `encValue`, one after another, so `writeAll encValue`
  here), `GroupKey::key_bytes` (`keyBytes`), and `GroupingId::derive` and
  `GroupKey::grouping_id` (`groupingId`);
- `crates/foundation/defra-core/src/view_block/header.rs` `GroupHeader::grouping_id`: the
  grouping ID read from a header's `kind` and `key`;
- `crates/engine/storage/src/field_value.rs` and `crates/engine/storage/src/encoding/`:
  the `groupBy` value encoding (`encValue`, `readValue` here; `norm v` is what
  `decode_field_value` returns for the bytes `encode_field_value` writes for `v`);
- `sha2::Sha256`, as `GroupingId::derive` calls it: the hash, as its 32 raw bytes. Not a CID:
  `generate_cid_from_bytes` puts a CID's four numbers before the digest, 36 bytes in all, and
  the view keys hold exactly 32 (`ViewStateKeys.Gid`).

The RED witnesses at the end show each part of the encoding is needed: without the tag a
group of one and a root group of the same document collide; without the 0x00 slot for a
missing host, two different tuples collide; without self-delimiting values, two different
`groupBy` lists collide; without hashing the key, a header has no size limit
(`red_raw_key_unbounded`); without the kind, no reader can read back both a `String` and a
`Bytes` that encode alike (`red_kind_free_reader_impossible`); and without `norm`, no reader can
give back both `0.0` and `-0.0` (`red_exact_readback_impossible`), which are one group.
-/
namespace ViewGroupingId

open ViewBytes ViewCid

-- A docID's 16 UUID bytes.
abbrev DocId := Fixed 16

-- A group's kind and key. `Value` is a `groupBy` field's value.
inductive GroupKey (Value : Type) where
  -- A group of one source document.
  | source (doc : DocId)
  -- The root of a query with relations and no aggregates.
  | root (doc : DocId)
  -- The one host an aggregate hangs off.
  | host (doc : DocId)
  -- Several hosts, in query order; `none` for a host that is missing.
  | hostTuple (slots : List (Option DocId))
  -- The `groupBy` values, in the query's `groupBy` order.
  | groupKey (values : List Value)
  -- The bytes a lens's `group` export returned.
  | lensFn (bytes : Bytes)
  -- The view's collection ID, for an All-scope view.
  | collection (cid : CidBin)

-- One slot of a host tuple: 0x00 for a missing host, else 0x01 and the docID.
def writeSlot : Option DocId → Bytes
  -- Missing host: one byte.
  | none => [0]
  -- Present host: a marker and its 16 bytes.
  | some d => 1 :: d.val

-- Read one slot of a host tuple.
def readSlot : Bytes → Option (Option DocId × Bytes)
  -- No bytes: no slot.
  | [] => none
  -- The marker says which.
  | b :: r =>
    -- 0x00: a missing host.
    if b = 0 then some (none, r)
    -- 0x01: a host's 16 docID bytes follow.
    else if b = 1 then
      match readFixed 16 r with
      -- The 16 bytes are there.
      | some (d, r') => some (some d, r')
      -- They are not.
      | none => none
    -- Any other marker: not a slot.
    else none

-- A slot reads back, whatever follows it.
theorem readSlot_append (s : Option DocId) (rest : Bytes) :
    readSlot (writeSlot s ++ rest) = some (s, rest) := by
  -- A missing host or a present one.
  cases s with
  -- 0x00, read as missing.
  | none => simp [writeSlot, readSlot]
  -- 0x01 and 16 bytes, read as that host.
  | some d => simp [writeSlot, readSlot, readFixed_append d rest]

-- The slot reader is a reader for the slot writer.
theorem slot_reads : Reads writeSlot readSlot := readSlot_append

-- A slot is never empty.
theorem writeSlot_ne_nil (s : Option DocId) : writeSlot s ≠ [] := by
  -- Both kinds of slot start with a marker byte.
  cases s <;> simp [writeSlot]

section
-- The `groupBy` field kinds and values. The encoding writes a value without its kind; the
-- reader is told the kind, as the Rust decoder is told the field's `FieldKind`.
variable {Kind Value : Type} (encValue : Value → Bytes)
  (readValue : Kind → Bytes → Option (Value × Bytes))

-- Whether each value has its position's kind, given which values a kind has (`ofKind`).
def Fits (ofKind : Kind → Value → Prop) : List Kind → List Value → Prop
  -- No positions, no values.
  | [], [] => True
  -- A position and a value: the value has the kind, and the rest fit.
  | k :: ks, v :: vs => ofKind k v ∧ Fits ofKind ks vs
  -- More positions than values, or more values than positions.
  | _, _ => False

-- Read one value per kind, in order, and require the key to end there.
def readTyped : List Kind → Bytes → Option (List Value)
  -- No positions left: the key must have ended.
  | [], [] => some []
  -- No positions left but bytes left: not a group key of this definition.
  | [], _ :: _ => none
  -- Read a value of the next kind, then the rest.
  | k :: ks, b =>
    match readValue k b with
    -- The value is there: put it in front of the rest.
    | some (v, rest) => (readTyped ks rest).map (v :: ·)
    -- It is not.
    | none => none

-- The kind tag of each kind.
def kindTag : GroupKey Value → Nat
  -- 0x00.
  | .source _ => 0
  -- 0x01.
  | .root _ => 1
  -- 0x02.
  | .host _ => 2
  -- 0x03.
  | .hostTuple _ => 3
  -- 0x04.
  | .groupKey _ => 4
  -- 0x05.
  | .lensFn _ => 5
  -- 0x06.
  | .collection _ => 6

-- The whole key of each kind, before any hashing. For a group key and a lens function it is
-- what gets hashed, and no block holds it.
def rawKey : GroupKey Value → Bytes
  -- The docID's 16 bytes.
  | .source d => d.val
  -- The root's 16 bytes.
  | .root d => d.val
  -- The host's 16 bytes.
  | .host d => d.val
  -- One slot per host, one after another.
  | .hostTuple slots => writeAll writeSlot slots
  -- Each value's encoding, one after another.
  | .groupKey values => writeAll encValue values
  -- The lens bytes as they are.
  | .lensFn bytes => bytes
  -- The collection ID's binary CID.
  | .collection c => c.bytes

-- The tag byte, then the raw key: the grouping ID's input if no key were hashed.
def rawInput (k : GroupKey Value) : Bytes := kindTag k :: rawKey encValue k

-- The hash, as a parameter: SHA-256 in the code, any function to 32 bytes here.
variable (sha : Bytes → Fixed 32)

-- The key bytes of each kind, as the header's `key` field holds them.
def keyBytes : GroupKey Value → Bytes
  -- The `groupBy` values, of any size: their hash.
  | .groupKey values => (sha (rawKey encValue (.groupKey values))).val
  -- The lens's bytes, of any size: their hash.
  | .lensFn bytes => (sha bytes).val
  -- Every other kind: the raw key.
  | k => rawKey encValue k

-- A `groupBy` or lens function group's key is 32 bytes, whatever the values' size.
theorem keyBytes_hashed_length (values : List Value) (bytes : Bytes) :
    (keyBytes encValue sha (.groupKey values)).length = 32 ∧
      (keyBytes (Value := Value) encValue sha (.lensFn bytes)).length = 32 :=
  -- A hash is 32 bytes.
  ⟨(sha _).property, (sha _).property⟩

-- The grouping ID's input: the tag byte, then the key bytes the header holds.
def input (k : GroupKey Value) : Bytes := kindTag k :: keyBytes encValue sha k

-- Hashing keys splits no group: equal unhashed inputs give equal inputs, whatever the hash.
theorem input_of_rawInput {a b : GroupKey Value} (h : rawInput encValue a = rawInput encValue b) :
    input encValue sha a = input encValue sha b := by
  -- The tags are equal, and so are the raw keys.
  have ht := (List.cons.inj h).1
  have hk := (List.cons.inj h).2
  -- Different kinds have different tags; one kind is hashed on both sides or on neither.
  cases a <;> cases b <;> simp_all [input, kindTag, keyBytes, rawKey]

-- And it joins none: two inputs are equal exactly when the two unhashed ones are, unless the
-- two raw keys are different rows that the hash gives one digest.
theorem input_eq_iff_rawInput (a b : GroupKey Value)
    (hk : ¬ Collide sha (rawKey encValue a) (rawKey encValue b)) :
    input encValue sha a = input encValue sha b ↔ rawInput encValue a = rawInput encValue b := by
  -- Two equal hashes of the two raw keys mean equal raw keys.
  have hs : (sha (rawKey encValue a)).val = (sha (rawKey encValue b)).val →
      rawKey encValue a = rawKey encValue b :=
    fun e => eq_of_not_collide hk (Subtype.ext e)
  refine ⟨?_, input_of_rawInput encValue sha⟩
  -- Different kinds differ in their tag either way; one kind is hashed on both sides or neither.
  cases a <;> cases b <;> simp_all [input, rawInput, kindTag, keyBytes, rawKey]

-- Read exactly `n` bytes, with nothing after them.
def readExact (n : Nat) (key : Bytes) : Option (Fixed n) :=
  -- Read the bytes, and require the key to end there.
  match readFixed n key with
  -- Exactly `n` bytes.
  | some (d, []) => some d
  -- Too few or too many.
  | _ => none

-- The definition's `groupBy` kinds, in the query's `groupBy` order.
variable (kinds : List Kind)

-- Read a raw key back, given its kind tag. The key is the whole rest of the raw input.
def readKey (tag : Nat) (key : Bytes) : Option (GroupKey Value) :=
  -- 0x00: a docID.
  if tag = 0 then (readExact 16 key).map .source
  -- 0x01: a docID.
  else if tag = 1 then (readExact 16 key).map .root
  -- 0x02: a docID.
  else if tag = 2 then (readExact 16 key).map .host
  -- 0x03: slots until the key ends.
  else if tag = 3 then (readAll readSlot key.length key).map .hostTuple
  -- 0x04: one value per `groupBy` kind, and then the key ends.
  else if tag = 4 then (readTyped readValue kinds key).map .groupKey
  -- 0x05: the lens's bytes; nothing follows them, so they need no length.
  else if tag = 5 then some (.lensFn key)
  -- 0x06: one CID, and nothing after it.
  else if tag = 6 then
    match readCid key with
    -- A CID that ends the key.
    | some (c, []) => some (.collection c)
    -- Anything else.
    | _ => none
  -- No other tag is a kind.
  else none

-- Read a raw input back: its first byte is the tag.
def readInput : Bytes → Option (GroupKey Value)
  -- No bytes: no tag.
  | [] => none
  -- The tag, then the key.
  | tag :: key => readKey readValue kinds tag key

-- Reading 16 docID bytes with nothing after them gives the docID.
theorem readExact_self {n : Nat} (d : Fixed n) : readExact n d.val = some d := by
  -- The fixed reader leaves nothing.
  simp [readExact, readFixed_self d]

-- Reading back every value list: needs the values' encoding to be self-delimiting and nonempty.
theorem readAll_self {α : Type} {w : α → Bytes} {rd : Bytes → Option (α × Bytes)}
    (h : Reads w rd) (hne : ∀ x, w x ≠ []) (xs : List α) :
    readAll rd (writeAll w xs).length (writeAll w xs) = some xs :=
  -- One step per byte is enough.
  readAll_writeAll h hne xs _ (Nat.le_refl _)

-- Which values each kind has.
variable (ofKind : Kind → Value → Prop)

-- A value's standard form: what decoding its bytes gives.
variable (norm : Value → Value)

-- What the `groupBy` encoding must give, first: told the kind, a value of that kind is read
-- back in its standard form, whatever follows it.
variable (hv : ∀ k v rest, ofKind k v → readValue k (encValue v ++ rest) = some (norm v, rest))

-- And second: a value and its standard form are written alike.
variable (hn : ∀ k v, ofKind k v → encValue (norm v) = encValue v)

-- A group with its `groupBy` values in standard form. Two keys name the same group exactly
-- when these are equal.
def normKey : GroupKey Value → GroupKey Value
  -- A group key: each value in its standard form.
  | .groupKey vs => .groupKey (vs.map norm)
  -- Every other kind has one form only.
  | k => k

include hv in
-- Values that fit the kinds, written one after another, read back as their standard forms.
theorem readTyped_writeAll : ∀ (ks : List Kind) (vs : List Value), Fits ofKind ks vs →
    readTyped readValue ks (writeAll encValue vs) = some (vs.map norm)
  -- No positions, no values: no bytes, read as no values.
  | [], [], _ => by simp [writeAll, readTyped]
  -- A position and a value: read the value under its kind, then the rest.
  | k :: ks, v :: vs, ⟨hk, hf⟩ => by
    -- The value reads back with the rest's bytes after it, and the rest reads back.
    simp [writeAll, readTyped, hv k v _ hk, readTyped_writeAll ks vs hf]
  -- Lengths that differ never fit.
  | [], _ :: _, h => h.elim
  -- Lengths that differ never fit.
  | _ :: _, [], h => h.elim

-- A group is well-formed under the definition: a group key's values fit its kinds.
def WellFormed : GroupKey Value → Prop
  -- A group key: each value has its position's kind.
  | .groupKey vs => Fits ofKind kinds vs
  -- Every other kind of key is always well-formed.
  | _ => True

include hn in
-- Values that fit the kinds are written alike in their standard forms.
theorem writeAll_norm : ∀ (ks : List Kind) (vs : List Value), Fits ofKind ks vs →
    writeAll encValue (vs.map norm) = writeAll encValue vs
  -- No values: no bytes either way.
  | [], [], _ => rfl
  -- The first value is written alike, and so are the rest.
  | k :: ks, v :: vs, ⟨hk, hf⟩ => by
    simp [writeAll, hn k v hk, writeAll_norm ks vs hf]
  -- Lengths that differ never fit.
  | [], _ :: _, h => h.elim
  -- Lengths that differ never fit.
  | _ :: _, [], h => h.elim

include hv in
-- Every well-formed key reads back, in standard form, under its own tag.
theorem readKey_rawKey (k : GroupKey Value) (wf : WellFormed kinds ofKind k) :
    readKey readValue kinds (kindTag k) (rawKey encValue k) = some (normKey norm k) := by
  -- One kind at a time.
  cases k with
  -- A docID, under 0x00.
  | source d => simp [kindTag, rawKey, readKey, normKey, readExact_self d]
  -- A docID, under 0x01.
  | root d => simp [kindTag, rawKey, readKey, normKey, readExact_self d]
  -- A docID, under 0x02.
  | host d => simp [kindTag, rawKey, readKey, normKey, readExact_self d]
  -- The slots, under 0x03.
  | hostTuple s =>
    simp [kindTag, rawKey, readKey, normKey, readAll_self slot_reads writeSlot_ne_nil s]
  -- The values, under 0x04.
  | groupKey vs =>
    simp [kindTag, rawKey, readKey, normKey,
      readTyped_writeAll encValue readValue ofKind norm hv kinds vs wf]
  -- The bytes, under 0x05.
  | lensFn b => simp [kindTag, rawKey, readKey, normKey]
  -- The CID, under 0x06.
  | collection c => simp [kindTag, rawKey, readKey, normKey, readCid_self c]

include hv in
-- A well-formed group's raw input reads back to its kind and key, in standard form.
theorem readInput_rawInput (k : GroupKey Value) (wf : WellFormed kinds ofKind k) :
    readInput readValue kinds (rawInput encValue k) = some (normKey norm k) := by
  -- The first byte is the tag; the rest is the key.
  simp only [rawInput, readInput]
  -- And the key reads back under its tag.
  exact readKey_rawKey encValue readValue kinds ofKind norm hv k wf

include hn in
-- A well-formed group and its standard form give the same raw input.
theorem rawInput_normKey (k : GroupKey Value) (wf : WellFormed kinds ofKind k) :
    rawInput encValue (normKey norm k) = rawInput encValue k := by
  -- Only a group key changes, and its values are written alike.
  cases k with
  -- The values' bytes are the same, under the same tag.
  | groupKey vs =>
    simp [rawInput, kindTag, rawKey, normKey, writeAll_norm encValue ofKind norm hn kinds vs wf]
  -- Every other kind is already its standard form.
  | _ => rfl

include hv hn in
-- Two well-formed groups give the same raw input exactly when they are the same group.
theorem rawInput_eq_iff {a b : GroupKey Value} (wa : WellFormed kinds ofKind a)
    (wb : WellFormed kinds ofKind b) :
    rawInput encValue a = rawInput encValue b ↔ normKey norm a = normKey norm b := by
  constructor
  -- Same bytes: read them back both ways; one reading, one answer.
  · intro e
    -- The first input reads back to the first group.
    have ha := readInput_rawInput encValue readValue kinds ofKind norm hv a wa
    -- It is the second input, which reads back to the second group.
    rw [e, readInput_rawInput encValue readValue kinds ofKind norm hv b wb] at ha
    -- So the two groups are one.
    exact (Option.some.inj ha).symm
  -- Same group: each input is its standard form's input, and those are the same.
  · intro h
    rw [← rawInput_normKey encValue kinds ofKind norm hn a wa, h,
      rawInput_normKey encValue kinds ofKind norm hn b wb]

include hv hn in
-- Two well-formed groups give the same input bytes exactly when they are the same group:
-- different groups never share an input, and one group never has two. As above, unless the two
-- raw keys collide.
theorem input_eq_iff {a b : GroupKey Value}
    (hk : ¬ Collide sha (rawKey encValue a) (rawKey encValue b))
    (wa : WellFormed kinds ofKind a) (wb : WellFormed kinds ofKind b) :
    input encValue sha a = input encValue sha b ↔ normKey norm a = normKey norm b :=
  -- Hashing the key changes nothing, and unhashed it holds.
  (input_eq_iff_rawInput encValue sha a b hk).trans
    (rawInput_eq_iff encValue readValue kinds ofKind norm hv hn wa wb)

-- Two inputs with different tags differ in their first byte.
theorem input_tag_differs {a b : GroupKey Value} (h : kindTag a ≠ kindTag b) :
    input encValue sha a ≠ input encValue sha b := by
  -- Equal inputs would have equal first bytes.
  intro e
  -- Compare first bytes.
  exact h (List.cons.inj e).1

-- The grouping ID: the hash of the input.
def groupingId (k : GroupKey Value) : Fixed 32 := sha (input encValue sha k)

-- A group's grouping ID depends only on its kind and key: every node derives the same one.
theorem groupingId_deterministic {a b : GroupKey Value} (h : a = b) :
    groupingId encValue sha a = groupingId encValue sha b := by
  -- Same group, same input, same hash.
  rw [h]

include hv hn in
-- One group never gets two grouping IDs: keys with one standard form share one, whatever the hash.
theorem groupingId_of_same {a b : GroupKey Value} (wa : WellFormed kinds ofKind a)
    (wb : WellFormed kinds ofKind b) (h : normKey norm a = normKey norm b) :
    groupingId encValue sha a = groupingId encValue sha b := by
  -- The same raw input, so the same input, so the same hash.
  rw [groupingId, groupingId, input_of_rawInput encValue sha
    ((rawInput_eq_iff encValue readValue kinds ofKind norm hv hn wa wb).2 h)]

include hv hn in
-- Two different groups share a grouping ID only where the hash gives one digest to two different
-- rows of bytes, and these are the rows: the two raw keys, or the two inputs. This holds of any
-- hash, SHA-256 included, and supposes nothing of it.
theorem groupingId_names_one_group {a b : GroupKey Value} (wa : WellFormed kinds ofKind a)
    (wb : WellFormed kinds ofKind b) (hne : normKey norm a ≠ normKey norm b)
    (e : groupingId encValue sha a = groupingId encValue sha b) :
    Collide sha (rawKey encValue a) (rawKey encValue b) ∨
      Collide sha (input encValue sha a) (input encValue sha b) := by
  -- Either the raw keys are such a pair, or they are not.
  by_cases hk : Collide sha (rawKey encValue a) (rawKey encValue b)
  · exact Or.inl hk
  -- If not, different groups have different inputs, and those have one hash.
  · exact Or.inr ⟨fun h => hne ((input_eq_iff encValue readValue sha kinds ofKind norm hv hn
      hk wa wb).1 h), e⟩

include hv hn in
-- So where neither pair collides, two well-formed groups share a grouping ID exactly when they
-- are the same group.
theorem groupingId_eq_iff {a b : GroupKey Value}
    (hk : ¬ Collide sha (rawKey encValue a) (rawKey encValue b))
    (hi : ¬ Collide sha (input encValue sha a) (input encValue sha b))
    (wa : WellFormed kinds ofKind a) (wb : WellFormed kinds ofKind b) :
    groupingId encValue sha a = groupingId encValue sha b ↔ normKey norm a = normKey norm b := by
  refine ⟨fun e => Classical.byContradiction fun hne => ?_,
    groupingId_of_same encValue readValue sha kinds ofKind norm hv hn wa wb⟩
  -- Two groups with one ID would be one of the two collisions.
  exact (groupingId_names_one_group encValue readValue sha kinds ofKind norm hv hn wa wb hne e).elim
    hk hi

end

/-! ## RED witnesses: each part of the encoding is needed -/

-- RED (no tag): without the tag byte, a group of one and a root group of the same document
-- give the same bytes, so they would share a grouping ID.
theorem red_untagged_kinds_collide (sha : Bytes → Fixed 32) (d : DocId) :
    keyBytes (Value := Nat) (fun _ => []) sha (.source d) =
      keyBytes (Value := Nat) (fun _ => []) sha (.root d) := rfl

-- RED (key not hashed): whatever size is named, some lens key is longer, so a header holding
-- the raw key has no size limit, and every version of the group would hold it again.
theorem red_raw_key_unbounded (n : Nat) :
    ∃ b : Bytes, n < (rawKey (Value := Nat) (fun _ => []) (.lensFn b)).length :=
  -- One byte more than `n`.
  ⟨List.replicate (n + 1) 0, by simp [rawKey]⟩

-- A slot writer that writes nothing for a missing host.
def writeSlotNoMarker : Option DocId → Bytes
  -- Missing host: nothing.
  | none => []
  -- Present host: its bytes, with no marker.
  | some d => d.val

-- RED (no slot for a missing host): (missing, d) and (d, missing) give the same bytes,
-- so a book with no author and a book with no publisher could share a group.
theorem red_unmarked_slots_collide (d : DocId) :
    writeAll writeSlotNoMarker [none, some d] = writeAll writeSlotNoMarker [some d, none] := by
  -- Both are the docID's bytes.
  simp [writeAll, writeSlotNoMarker]

-- The same tuples with the 0x00 and 0x01 slots are different bytes.
theorem green_marked_slots_differ (d : DocId) :
    writeAll writeSlot [none, some d] ≠ writeAll writeSlot [some d, none] := by
  -- The first bytes are 0x00 and 0x01.
  simp [writeAll, writeSlot]

-- RED (values not self-delimiting): written as raw bytes, the `groupBy` lists ("ab", "c")
-- and ("a", "bc") give the same bytes, so two different groups would collide.
theorem red_raw_values_collide :
    writeAll (fun s : Bytes => s) [[97, 98], [99]] = writeAll (fun s : Bytes => s) [[97], [98, 99]] :=
  -- Both are "abc".
  rfl

-- A `groupBy` value as the storage codec sees it: a `String` or a `Bytes`, both written as
-- their bytes (`06 78 00 01` for "x" and b"x", ascending).
inductive TextOrBytes where
  -- A string's UTF-8 bytes.
  | str (b : Bytes)
  -- Raw bytes.
  | bytes (b : Bytes)

-- The two kinds, as the field's `FieldKind` says.
inductive TextOrBytesKind where
  -- A string field.
  | str
  -- A bytes field.
  | bytes

-- The storage encoding of "x" (0x78) as a string or as bytes: the same four bytes.
def encodeX : TextOrBytes → Bytes
  -- A string: the bytes encoding marker, the byte, the terminator.
  | .str b => 6 :: b ++ [0, 1]
  -- Bytes: exactly the same.
  | .bytes b => 6 :: b ++ [0, 1]

-- RED (no kind): `String("x")` and `Bytes(b"x")` give the same bytes, so a reader told no kind
-- cannot read both back: whatever it returns for those bytes, one of the two is wrong.
theorem red_kind_free_reader_impossible (rd : Bytes → Option (TextOrBytes × Bytes)) :
    ¬ (rd (encodeX (.str [120])) = some (.str [120], []) ∧
       rd (encodeX (.bytes [120])) = some (.bytes [120], [])) := by
  -- Suppose a reader read back both.
  rintro ⟨h1, h2⟩
  -- The two inputs are the same bytes, so its two answers are one answer.
  have h : rd (encodeX (.str [120])) = rd (encodeX (.bytes [120])) := rfl
  -- But one answer is a string and the other bytes.
  rw [h1, h2] at h
  -- A string is not bytes.
  simp at h

-- GREEN: told the kind, a reader reads the same bytes back as the value of that kind.
def readX : TextOrBytesKind → Bytes → Option (TextOrBytes × Bytes)
  -- A string field: the bytes are a string.
  | .str, 6 :: b :: 0 :: 1 :: rest => some (.str [b], rest)
  -- A bytes field: the bytes are bytes.
  | .bytes, 6 :: b :: 0 :: 1 :: rest => some (.bytes [b], rest)
  -- Anything else is not a one-byte value.
  | _, _ => none

-- The same four bytes read as "x" under a string kind and as b"x" under a bytes kind.
theorem green_kind_reader_reads_both :
    readX .str (encodeX (.str [120])) = some (.str [120], []) ∧
      readX .bytes (encodeX (.bytes [120])) = some (.bytes [120], []) := by
  -- Each side computes to its value.
  exact ⟨rfl, rfl⟩

-- The two float zeros, which are equal as numbers and differ in memory.
inductive Zero where
  -- `0.0`.
  | pos
  -- `-0.0`.
  | neg
  deriving DecidableEq

-- The storage encoding of a zero: one marker byte, whichever zero it is. The number stands for
-- the marker `FLOAT64_ZERO`; only its being the same for both matters.
def encodeZero : Zero → Bytes := fun _ => [0]

-- RED (no standard form): `0.0` and `-0.0` give the same bytes, so no reader gives back both
-- exactly. A proof that assumed exact read-back would hold for no real reader.
theorem red_exact_readback_impossible (rd : Bytes → Option (Zero × Bytes)) :
    ¬ ∀ z, rd (encodeZero z) = some (z, []) := by
  -- Suppose a reader gave back every zero exactly.
  intro h
  -- The two inputs are the same bytes, so its two answers are one answer.
  have e : some (Zero.pos, ([] : Bytes)) = some (Zero.neg, []) := (h .pos).symm.trans (h .neg)
  -- But the two zeros differ.
  simp at e

-- The decoder's standard zero: `0.0`.
def normZero : Zero → Zero := fun _ => .pos

-- A reader that gives the standard zero for the marker byte.
def readZero : Unit → Bytes → Option (Zero × Bytes)
  -- The marker: `0.0`, and whatever follows.
  | _, 0 :: rest => some (.pos, rest)
  -- Anything else is not a zero.
  | _, _ => none

-- GREEN: with standard forms the theorem applies to this encoding, and a document with `0.0`
-- and one with `-0.0` are in one group: they share a grouping ID.
theorem green_zeros_share_group (sha : Bytes → Fixed 32) :
    groupingId encodeZero sha (.groupKey [.pos]) = groupingId encodeZero sha (.groupKey [.neg]) :=
  -- The reader and the encoding meet the two premises, both keys hold one zero for one field,
  -- and both standard forms are `0.0`.
  groupingId_of_same encodeZero readZero sha [()] (fun _ _ => True) normZero
    (fun _ _ _ _ => rfl) (fun _ _ _ => rfl)
    (a := .groupKey [.pos]) (b := .groupKey [.neg]) ⟨trivial, trivial⟩ ⟨trivial, trivial⟩ rfl

end ViewGroupingId
