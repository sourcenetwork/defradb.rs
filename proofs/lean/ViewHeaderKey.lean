import ViewBlockEncoding
import ViewGroupingId

/-
# ViewHeaderKey: a received header's kind and key fit its view

The story, in plain words. A group header says which group its version belongs to, by a kind
tag and key bytes (`ViewGroupingId.lean`). A view's query and lens fix which kind all its
groups use, and each kind's key has one shape: 16 docID bytes, one slot per host, a 32-byte
hash, or the view's own collection ID. A node that computes a view always writes such a pair.

Who acts: a node that receives a header from a peer and checks it before storing it. What can
happen: the bytes are a header's exact canonical encoding (`ViewBlockEncoding.acceptHeader`)
and still hold a kind no group has, a kind this view does not use, or a key of the wrong shape.
That check compares bytes with their own re-encoding, so it cannot see any of this.

What must never happen:
- a header for a group that this view cannot have is stored. No source document belongs to
  such a group, so no maintenance would ever correct it, and its output would stay;
- a kind too large for one byte is cut down to one. The header's `kind` is a 64-bit integer and
  the grouping ID hashes one tag byte, so 260 cut to a byte would be 4 and name a real `groupBy`
  group (`red_cut_kind_joins_groups`);
- a header that a correct node wrote is refused.

The proofs:
- every header of a real group of the view passes (`keyFits_real`, `admitHeader_writer`);
- a header under any other kind is refused, unknown kinds and kinds above a byte included
  (`keyFits_wrong_kind`, `keyFits_unknown_kind`);
- a key that passes is a key of that kind: it is exactly some docID's bytes, some tuple of the
  right number of hosts, 32 bytes, or the view's collection ID (`keyFits_sound`);
- the receiver admits a header only when both checks pass (`admitHeader_iff`).

What this does not promise: that the group is real. A well-shaped key can name a document
nobody has, and a 32-byte hash of nothing. Only a trusted signer could rule that out (#4055).

Rust this stands for:
- `crates/foundation/defra-core/src/view_block/grouping.rs`: `GroupShape` (`GroupShape`),
  `GroupShape::kind` (`GroupShape.tag`) and `GroupShape::check` (`keyFits`, with `host_slots`
  for `isTuple`), which compares the kind as the whole `u64`;
- `crates/foundation/defra-core/src/view_block/header.rs` `GroupHeader::admit`
  (`admitHeader`): the re-encode check, then the kind and key. The view's definition gives the
  shape once a view's scope is derived (#4698), and a pull's receiver,
  `crates/database/views/src/sync/received.rs` `Assembly::blocks`, admits every header
  through it, with the shape `crates/database/db/src/view/pull.rs` `DB::view_to_pull` derives;
- `crates/foundation/defra-core/src/block_encode.rs` `encode`: the writer the view blocks follow.

RED witnesses: `red_bytes_check_alone` (with the exact-bytes check alone, a `groupBy` header
with a 31-byte key and a header of unknown kind 7 are both accepted) and
`red_cut_kind_joins_groups`.
-/
namespace ViewHeaderKey

open ViewBytes ViewCid ViewGroupingId ViewBlockEncoding

/-! ## The shape a view's definition fixes -/

-- The one kind a view's groups use, with what else the definition says about its keys.
inductive GroupShape where
  -- One group per source document.
  | source
  -- One group per root document.
  | root
  -- One group per host.
  | host
  -- One group per tuple of this many hosts.
  | hostTuple (hosts : Nat)
  -- One group per combination of `groupBy` values.
  | groupKey
  -- One group per value of the lens's `group` export.
  | lensFn
  -- One group for the whole view, keyed by this collection ID.
  | collection (id : CidBin)

-- The kind tag a view of this shape writes.
def GroupShape.tag : GroupShape → Nat
  -- 0x00 to 0x06, as `ViewGroupingId.kindTag`.
  | .source => 0
  | .root => 1
  | .host => 2
  | .hostTuple _ => 3
  | .groupKey => 4
  | .lensFn => 5
  | .collection _ => 6

-- Whether a key is made of exactly `n` host slots.
def isTuple (n : Nat) (key : Bytes) : Bool :=
  -- Read slots until the key ends, and count them.
  match readAll readSlot key.length key with
  -- Read to the end: the count must be the definition's.
  | some slots => slots.length == n
  -- Some bytes are not a slot.
  | none => false

-- Whether key bytes have the shape the view's kind needs.
def shapeFits : GroupShape → Bytes → Bool
  -- A docID: 16 bytes.
  | .source, key => key.length == 16
  | .root, key => key.length == 16
  | .host, key => key.length == 16
  -- One slot per host.
  | .hostTuple n, key => isTuple n key
  -- A SHA-256 hash: 32 bytes.
  | .groupKey, key => key.length == 32
  | .lensFn, key => key.length == 32
  -- The view's own collection ID, and no other.
  | .collection id, key => key == id.bytes

-- The whole check: the header's kind is the view's, and the key has its shape. The kind is
-- compared as the integer the header holds, never cut down to a byte first.
def keyFits (shape : GroupShape) (kind : Nat) (key : Bytes) : Bool :=
  -- Both must hold.
  kind == shape.tag && shapeFits shape key

/-! ## Every real group passes -/

section
-- A `groupBy` field's value, its encoding and the hash, as in `ViewGroupingId`.
variable {Value : Type} (encValue : Value → Bytes) (sha : Bytes → Fixed 32)

-- Whether a group can belong to a view of this shape.
def Belongs : GroupShape → GroupKey Value → Prop
  -- One kind of group per shape.
  | .source, .source _ => True
  | .root, .root _ => True
  | .host, .host _ => True
  -- A tuple names as many hosts as the query has, missing ones included.
  | .hostTuple n, .hostTuple slots => slots.length = n
  | .groupKey, .groupKey _ => True
  | .lensFn, .lensFn _ => True
  -- An All-scope view's one group is keyed by its own collection ID.
  | .collection id, .collection c => c = id
  -- Any other pairing: not a group of this view.
  | _, _ => False

-- The kind and key a correct node writes for a group of the view always pass.
theorem keyFits_real (shape : GroupShape) (g : GroupKey Value) (h : Belongs shape g) :
    keyFits shape (kindTag g) (keyBytes encValue sha g) = true := by
  -- Go through each pairing of a shape and a group.
  cases shape <;> cases g <;> simp only [Belongs] at h
  -- A source document, a root and a host: a docID is 16 bytes.
  case source.source d => simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, rawKey, d.property]
  case root.root d => simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, rawKey, d.property]
  case host.host d => simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, rawKey, d.property]
  -- A tuple: its slots read back, as many as were written.
  case hostTuple.hostTuple n slots =>
    simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, rawKey, isTuple,
      readAll_writeAll slot_reads writeSlot_ne_nil slots _ (Nat.le_refl _), h]
  -- `groupBy` values and a lens's bytes: a hash is 32 bytes.
  case groupKey.groupKey vs =>
    simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, (sha _).property]
  case lensFn.lensFn bytes =>
    simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, (sha _).property]
  -- The collection: the same ID, so the same bytes.
  case collection.collection id c =>
    simp [keyFits, kindTag, GroupShape.tag, shapeFits, keyBytes, rawKey, h]
end

/-! ## Nothing else passes -/

-- A header under any kind but the view's own is refused, whatever its key.
theorem keyFits_wrong_kind (shape : GroupShape) (kind : Nat) (key : Bytes)
    (h : kind ≠ shape.tag) : keyFits shape kind key = false := by
  -- The kinds are compared first.
  simp [keyFits, h]

-- A kind above 0x06 names no kind of group, so every view refuses it: 7 and 260 alike.
theorem keyFits_unknown_kind (shape : GroupShape) (kind : Nat) (key : Bytes) (h : 6 < kind) :
    keyFits shape kind key = false := by
  -- Every shape's tag is at most 6.
  have small : shape.tag ≤ 6 := by cases shape <;> simp [GroupShape.tag]
  -- So this kind is not the view's.
  exact keyFits_wrong_kind shape kind key (by omega)

-- What was read as a fixed-size piece is that piece, then the rest.
theorem readFixed_eq {n : Nat} {b r : Bytes} {x : Fixed n} (h : readFixed n b = some (x, r)) :
    b = x.val ++ r := by
  -- Only the branch with enough bytes reads anything.
  unfold readFixed at h
  split at h
  · -- The piece is the first `n` bytes and the rest is what follows.
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    rw [← h.1, ← h.2]
    exact (List.take_append_drop n b).symm
  · exact absurd h (by simp)

-- What was read as a host slot is that slot as written, then the rest.
theorem readSlot_eq {b r : Bytes} {s : Option DocId} (h : readSlot b = some (s, r)) :
    b = writeSlot s ++ r := by
  -- An empty key holds no slot.
  cases b with
  | nil => simp [readSlot] at h
  | cons m rest =>
    -- Look at the marker byte.
    simp only [readSlot] at h
    by_cases h0 : m = 0
    · -- 0x00: a missing host.
      simp only [h0, if_true, Option.some.injEq, Prod.mk.injEq] at h
      rw [← h.1, ← h.2, h0]
      rfl
    · by_cases h1 : m = 1
      · -- 0x01: 16 bytes of docID.
        cases hr : readFixed 16 rest with
        | none => simp [h1, hr] at h
        | some p =>
          obtain ⟨d, r'⟩ := p
          simp [h1, hr] at h
          rw [← h.1, ← h.2, h1, readFixed_eq hr]
          rfl
      · -- Any other marker reads nothing.
        simp [h0, h1] at h

-- What was read as a list of slots is those slots as written, with nothing left over.
theorem readSlots_eq : ∀ (fuel : Nat) (b : Bytes) (slots : List (Option DocId)),
    readAll readSlot fuel b = some slots → b = writeAll writeSlot slots
  -- No bytes: no slots.
  | fuel, [], slots, h => by
    cases fuel <;> simp [readAll] at h <;> rw [h] <;> rfl
  -- Bytes but no steps: nothing was read.
  | 0, _ :: _, _, h => by simp [readAll] at h
  | fuel + 1, m :: rest, slots, h => by
    -- Read the first slot.
    cases hr : readSlot (m :: rest) with
    | none => simp [readAll, hr] at h
    | some p =>
      obtain ⟨s, r⟩ := p
      -- The rest of the key is the rest of the slots.
      cases ht : readAll readSlot fuel r with
      | none => simp [readAll, hr, ht] at h
      | some more =>
        simp [readAll, hr, ht] at h
        -- Put the first slot back in front of the others.
        rw [← h, readSlot_eq hr, readSlots_eq fuel r more ht]
        rfl

-- What a passing key is, for each shape.
def IsKeyOf : GroupShape → Bytes → Prop
  -- Some docID's bytes.
  | .source, key => ∃ d : DocId, key = d.val
  | .root, key => ∃ d : DocId, key = d.val
  | .host, key => ∃ d : DocId, key = d.val
  -- Some tuple of exactly the query's number of hosts, as a writer writes it.
  | .hostTuple n, key => ∃ slots : List (Option DocId), slots.length = n ∧ key = writeAll writeSlot slots
  -- Some 32 bytes: whether they hash real values cannot be told from them.
  | .groupKey, key => ∃ digest : Fixed 32, key = digest.val
  | .lensFn, key => ∃ digest : Fixed 32, key = digest.val
  -- The view's own collection ID.
  | .collection id, key => key = id.bytes

-- A header that passes has the view's kind, and a key of exactly that kind's form.
theorem keyFits_sound (shape : GroupShape) (kind : Nat) (key : Bytes)
    (h : keyFits shape kind key = true) : kind = shape.tag ∧ IsKeyOf shape key := by
  -- Both parts of the check passed.
  simp only [keyFits, Bool.and_eq_true, beq_iff_eq] at h
  refine ⟨h.1, ?_⟩
  have hs := h.2
  cases shape
  -- The lengths are the right ones, so the key is such a piece.
  case source => exact ⟨⟨key, by simpa [shapeFits] using hs⟩, rfl⟩
  case root => exact ⟨⟨key, by simpa [shapeFits] using hs⟩, rfl⟩
  case host => exact ⟨⟨key, by simpa [shapeFits] using hs⟩, rfl⟩
  case groupKey => exact ⟨⟨key, by simpa [shapeFits] using hs⟩, rfl⟩
  case lensFn => exact ⟨⟨key, by simpa [shapeFits] using hs⟩, rfl⟩
  -- The slots were read to the end of the key, and their number is right.
  case hostTuple n =>
    simp only [shapeFits, isTuple] at hs
    cases hr : readAll readSlot key.length key with
    | none => simp [hr] at hs
    | some slots => exact ⟨slots, by simpa [hr] using hs, readSlots_eq _ _ _ hr⟩
  -- The same bytes.
  case collection id => simpa [shapeFits, IsKeyOf] using hs

/-! ## The receiver -/

section
-- DAG-CBOR's byte codec, as in `ViewBlockEncoding`, and the shape each definition fixes. A
-- receiver takes a header only under a definition it holds, so it can always look this up.
variable (ser : Cbor → Bytes) (deser : Bytes → Option Cbor) (shapeOf : CidV1 → GroupShape)

-- The receiver: the exact-bytes check, then the kind and key against the view's definition.
def admitHeader (b : Bytes) : Option Header :=
  match acceptHeader ser deser b with
  -- Canonical bytes: keep the header only if its kind and key fit its view.
  | some h => if keyFits (shapeOf h.view) h.kind.val h.key.val then some h else none
  -- Not a canonical header.
  | none => none

-- The receiver takes a header exactly when both checks pass.
theorem admitHeader_iff (b : Bytes) (h : Header) :
    admitHeader ser deser shapeOf b = some h ↔
      acceptHeader ser deser b = some h ∧ keyFits (shapeOf h.view) h.kind.val h.key.val = true := by
  -- See what the exact-bytes check gave.
  unfold admitHeader
  cases acceptHeader ser deser b with
  | none => simp
  | some g =>
    -- It gave `g`: the second check is on `g`.
    by_cases hf : keyFits (shapeOf g.view) g.kind.val g.key.val = true
    · simp only [hf, if_true, Option.some.injEq]
      exact ⟨fun e => ⟨e, e ▸ hf⟩, fun e => e.1⟩
    · simp only [hf, Option.some.injEq]
      constructor
      · intro e; exact absurd e (by simp)
      · intro e; exact absurd (e.1 ▸ e.2) hf

-- The header a correct node writes for a group of the view is taken.
theorem admitHeader_writer {Value : Type} (encValue : Value → Bytes) (sha : Bytes → Fixed 32)
    (hser : ∀ v, Canonical v = true → deser (ser v) = some v)
    (h : Header) (g : GroupKey Value) (real : Belongs (shapeOf h.view) g)
    (hk : h.kind.val = kindTag g) (hb : h.key.val = keyBytes encValue sha g) :
    admitHeader ser deser shapeOf (encodeHeader ser h) = some (canon h) := by
  -- Its bytes are canonical, and sorting the parents leaves its view, kind and key alone.
  refine (admitHeader_iff ser deser shapeOf _ _).mpr
    ⟨acceptHeader_encodeHeader ser deser hser h, ?_⟩
  show keyFits (shapeOf h.view) h.kind.val h.key.val = true
  -- The kind and key are a real group's.
  rw [hk, hb]
  exact keyFits_real encValue sha _ g real

-- A header whose kind and key do not fit its view is refused, canonical or not.
theorem admitHeader_refuses (b : Bytes) (h : Header) (ha : acceptHeader ser deser b = some h)
    (hf : keyFits (shapeOf h.view) h.kind.val h.key.val = false) :
    admitHeader ser deser shapeOf b = none := by
  -- The first check passes and the second fails.
  simp [admitHeader, ha, hf]

/-! ## RED witnesses -/

-- RED (exact bytes alone): with no parents to sort, a `groupBy` header with a 31-byte key and a
-- header of unknown kind 7 both pass the exact-bytes check, and no view's kind and key check.
theorem red_bytes_check_alone (hser : ∀ v, Canonical v = true → deser (ser v) = some v)
    (count priority : U64) (root : Option CidV1) (view : CidV1) (shape : GroupShape) :
    let short : Header := ⟨4, ⟨List.replicate 31 0, by decide⟩, priority, count, [], root, view⟩
    let unknown : Header := ⟨7, ⟨List.replicate 32 0, by decide⟩, priority, count, [], root, view⟩
    (acceptHeader ser deser (encodeHeader ser short) = some (canon short) ∧
      keyFits shape short.kind.val short.key.val = false) ∧
    (acceptHeader ser deser (encodeHeader ser unknown) = some (canon unknown) ∧
      keyFits shape unknown.kind.val unknown.key.val = false) := by
  -- The exact-bytes check takes anything the writer can encode.
  refine ⟨⟨acceptHeader_encodeHeader ser deser hser _, ?_⟩,
    ⟨acceptHeader_encodeHeader ser deser hser _, ?_⟩⟩
  -- Kind 4: a `groupBy` view wants 32 bytes, and every other view another kind.
  · by_cases e : (4 : Nat) = shape.tag
    · cases shape <;> simp [GroupShape.tag] at e
      rfl
    · exact keyFits_wrong_kind shape _ _ e
  -- Kind 7 is no kind at all.
  · exact keyFits_unknown_kind shape 7 _ (by decide)
end

-- RED (cut the kind to a byte): kind 260 cut to one byte is 4, so a header of no known kind
-- would hash to the grouping ID of a real `groupBy` group with the same key. Compared as the
-- integer it is, it is refused.
theorem red_cut_kind_joins_groups (key : Bytes) :
    (260 % 256) :: key = GroupShape.groupKey.tag :: key ∧
      keyFits .groupKey 260 key = false :=
  -- 260 is 256 and 4; and it is above 6.
  ⟨rfl, keyFits_unknown_kind _ _ _ (by decide)⟩

end ViewHeaderKey
