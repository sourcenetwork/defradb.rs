import ViewBytes
import ViewCid

/-
# ViewBlockEncoding: one view block, one byte form, one CID

The story, in plain words. A view writes two new kinds of block, each a DAG-CBOR map named
by a CIDv1 (codec 0x71, SHA-256):

- the view item: `group` (its group header's CID), `index` (its output index), `output`
  (the output document), `view` (its view definition's CID);
- the input group header: `kind`, `key`, `priority`, `count`, `parents` (the CIDs of the
  versions it follows, each once, sorted by their binary bytes), `root` (its member tree root's CID, or
  null), `view`.

Who acts: the node that writes a block, and the node that receives one. What can happen: the
writer learns a merge's parents in whatever order they arrived, perhaps one of them twice; the receiver gets bytes from
anyone, and DAG-CBOR readers accept more byte forms than the canonical one (map fields in
another order, for one).

What must never happen: one logical block under two CIDs. The proofs here:
- the writer's bytes depend only on the set of parents, not on the order they arrived in or
  how often one was named, because it drops repeats and sorts by binary bytes
  (`encodeHeader_parents_set`), so two nodes that merge the same heads write the same header
  and the same CID;
- decoding the writer's bytes gives the block back (`decodeHeader_encodeHeader`), and the
  receiver accepts them (`acceptHeader_encodeHeader`);
- the receiver re-encodes what it decoded and accepts only an exact match, so the only bytes
  it ever accepts are the canonical encoding (`acceptHeader_canonical`); bytes with unsorted
  parents (`acceptHeader_rejects_unsorted`), a parent listed twice
  (`acceptHeader_rejects_repeated`) or fields out of order
  (`acceptHeader_rejects_reordered`) are refused, and any two accepted forms of one logical
  block are the same bytes (`accepted_same_content_same_bytes`);
- the same holds for a view item, its output document included, however deep a map in it lies
  (`acceptItem_canonical`, `acceptItem_rejects_reordered`), and an item whose output is not a
  map is no view item (`ofCbor_rejects_non_map_output`);
- a view's output stores a float negative zero as `0.0`: writing a number keeps every finite
  float but `-0.0`, which it writes as `0.0` (`writeFloat_keeps`,
  `green_neg_zero_written_as_zero`), so one number has one byte form (`writeFloat_one_form`);
  the receiver accepts only bytes some writer writes (`acceptItem_rejects_unwritten`), and so
  refuses bytes that, read as written (`RawCbor`, which can hold `-0.0`), hold a `-0.0`, such
  as a float written `0xfb 0x80 0x00 …`, whatever a lenient reader makes of them: the writer's
  bytes hold none, so the re-encode differs (`acceptItem_rejects_neg_zero`).

This check sees only bytes. That a header's kind and key fit its view is a second check,
proved in `ViewHeaderKey.lean`.

DAG-CBOR is abstracted at the level these need. A CBOR value is a tree (`Cbor`); the byte
codec is a pair of parameters `ser` and `deser`, with three hypotheses, the DAG-CBOR library's
contract, not proved here:
- `deser` reads back what `ser` wrote of a canonical value (`Canonical`: every map's keys in
  DAG-CBOR's order, none twice);
- whatever value with no map key twice (`NoDupKeys`) `ser` is given, the bytes it writes are
  some canonical value's, because `serde_ipld_dagcbor` sorts a map's keys before writing them.
  So a map written out of order comes out as the canonical map's bytes, and no reader could
  give both maps back. The library does not remove a repeated key, so the hypothesis is only
  about values without one; the writer never builds one, since a document's keys are unique;
- `deser` never gives back a map with a key twice: the library's default decoder refuses a key
  that does not come after the one before. The reader may still take keys out of order; the
  receiver does not rely on that.
Only the view item needs the last two: its output document holds maps the view never looks
inside, and they are what put their keys in order too, and keep each key once.

The hypotheses speak only of values the library can write, because `Cbor` holds no others: an
unsigned integer is a `U64` and a negative one an `i64`, a float is a finite 64-bit one other
than `-0.0` (`serde_ipld_dagcbor`'s decoder refuses a negative zero), a map
key and a text are valid UTF-8 (`Text`), a byte is below 256 (`ByteStr`), and a link is a valid
CIDv1 (`CidV1`). These are the values a document's fields become
(`crates/building-blocks/document/src/encoding_cbor.rs`).
`deser` may accept other byte forms too, such as a map whose keys a peer wrote out of order
by hand; that is exactly what the re-encode check is for. Map keys are
written in DAG-CBOR's canonical order (shorter first, then bytewise), checked by
`headerKeys_canonical` and `itemKeys_canonical`. SHA-256 is the parameter `sha`; its
collision resistance is never an axiom, nor the claim that no two rows of bytes share a hash,
which is false of every hash: `cid_names_one_header` asks only that the two headers' own bytes
are not such a pair (`ViewBytes.Collide`).

Rust this stands for:
- `crates/foundation/defra-core/src/block_encode.rs` `encode`: today's DAG-CBOR writer of
  document blocks, whose `head`, `text`, `bytes` and `cid` the view blocks' writer uses;
- `crates/foundation/defra-core/src/block.rs` `generate_cid_from_bytes`: the CIDv1 of the bytes;
- `crates/foundation/defra-core/src/view_block/cbor.rs`: `value` and `map` (`ser`, every map's
  keys sorted by `key_order`, `keyBefore` here), and `Fields::decode` (`deser`, which is
  `serde_ipld_dagcbor::from_slice`);
- `crates/foundation/defra-core/src/view_block/header.rs`: `GroupHeader` (`Header`),
  `sort_parents` (`sortParents`), `GroupHeader::encode` (`encodeHeader`), `GroupHeader::decode`
  (`decodeHeader`) and `GroupHeader::accept` (`acceptHeader`), which also names a parent
  listed twice or out of order through `check_parents`;
- `crates/foundation/defra-core/src/view_block/item.rs`: `ViewItem`, `ViewItem::encode`
  (`encodeItem`), `ViewItem::decode` (`decodeItem`) and `ViewItem::accept` (`acceptItem`);
- `crates/foundation/defra-core/src/view_block/canonical.rs` `Reader`: both `accept`s check the
  bytes where they lie instead of decoding and writing them again. `ViewItemCheck.lean` proves
  that this takes exactly the writer's bytes, which is what the re-encode check here stands for;
- `crates/foundation/defra-core/src/view_block/output.rs` `OutputDocument`: the output map;
  its `number_to_ipld` (a JSON number to a float) and `cbor.rs` `value` (writing a float)
  both write `-0.0` as `0.0`, which `writeFloat` stands for.
- `crates/database/views/src/sync/received.rs` `Assembly::blocks`: a pull's receiver, which
  checks every block against its CID and takes a header or an item only through `accept`.

RED witnesses: `red_unsorted_encoder_order_dependent` (an encoder that skips the sort writes
two different byte forms for one merge), `red_sort_only_takes_repeats` (a writer and receiver
that only sort take one parent listed once and twice as two blocks), and `red_reordered_fields_decode` (without the
re-encode check, wire bytes holding the header's fields in reverse key order, which our writer
never produces, decode to the same header under other bytes), and
`red_unsorted_output_taken` (a writer that does not sort the maps inside an output would let a
peer's reordered output document pass the re-encode check), and `red_neg_zero_two_forms` (a
writer that kept a float's bits as given, `-0.0` included, writes the outputs `{"score": 0.0}`
and `{"score": -0.0}`, one number, as two byte forms, and so under two CIDs unless those two
rows collide under SHA-256; and the strict decoder refuses the second form's float).
-/
namespace ViewBlockEncoding

open ViewBytes ViewCid

/-! ## Parents: each once, sorted by their binary bytes -/

-- One CID comes no later than another when its binary bytes do.
def cidLe (c d : CidV1) : Bool := lexLe c.val.bytes d.val.bytes

-- The parent order: any two CIDs compare one way or the other.
theorem cidLe_total (c d : CidV1) : (cidLe c d || cidLe d c) = true :=
  -- It is the byte order's.
  lexLe_total c.val.bytes d.val.bytes

-- The parent order chains.
theorem cidLe_trans (a b c : CidV1) : cidLe a b = true → cidLe b c = true → cidLe a c = true :=
  -- It is the byte order's.
  lexLe_trans a.val.bytes b.val.bytes c.val.bytes

-- Two CIDs that each come no later than the other are the same CID: their bytes are equal.
theorem cidLe_antisymm (c d : CidV1) (h1 : cidLe c d = true) (h2 : cidLe d c = true) : c = d :=
  -- Equal bytes, and a CID's bytes name it.
  Subtype.ext (bytes_inj (lexLe_antisymm c.val.bytes d.val.bytes h1 h2))

-- Two CIDs can be compared for equality.
deriving instance DecidableEq for CidBin

-- Keep one of each parent: the first, with every later repeat of it dropped.
def dropRepeats : List CidV1 → List CidV1
  -- Nothing to drop.
  | [] => []
  -- Keep this one, and drop it from the rest.
  | c :: cs => c :: (dropRepeats cs).filter (· ≠ c)

-- Dropping repeats loses no parent and adds none.
theorem mem_dropRepeats (c : CidV1) : ∀ ps : List CidV1, c ∈ dropRepeats ps ↔ c ∈ ps
  -- Nothing in, nothing out.
  | [] => by simp [dropRepeats]
  | d :: ds => by
    -- `c` is the first parent, or is among the rest, where the claim holds by induction.
    simp only [dropRepeats, List.mem_cons, List.mem_filter, mem_dropRepeats c ds,
      decide_eq_true_eq]
    by_cases e : c = d <;> simp [e]

-- After dropping repeats, every parent is there once.
theorem dropRepeats_nodup : ∀ ps : List CidV1, (dropRepeats ps).Nodup
  -- Nothing repeats in an empty list.
  | [] => by simp [dropRepeats]
  | d :: ds => by
    -- The first was dropped from the rest, and the rest has no repeats by induction.
    refine List.nodup_cons.mpr ⟨by simp, ?_⟩
    exact List.Pairwise.sublist (List.filter_sublist _) (dropRepeats_nodup ds)

-- A header's parents as it writes them: each once, sorted by binary bytes.
def sortParents (ps : List CidV1) : List CidV1 := (dropRepeats ps).mergeSort cidLe

-- Sorted parents are in order.
theorem sortParents_sorted (ps : List CidV1) :
    (sortParents ps).Pairwise (fun a b => cidLe a b = true) :=
  -- The library's merge sort sorts by any total, chaining order.
  List.sorted_mergeSort (le := cidLe) cidLe_trans cidLe_total (dropRepeats ps)

-- Sorted parents hold each parent once.
theorem sortParents_nodup (ps : List CidV1) : (sortParents ps).Nodup :=
  -- The library's merge sort only reorders, and there were no repeats left.
  (List.mergeSort_perm (dropRepeats ps) cidLe).nodup_iff.mpr (dropRepeats_nodup ps)

-- Sorted parents are exactly the parents given.
theorem mem_sortParents (c : CidV1) (ps : List CidV1) : c ∈ sortParents ps ↔ c ∈ ps :=
  -- Sorting only reorders, and dropping repeats loses no parent.
  (List.mergeSort_perm (dropRepeats ps) cidLe).mem_iff.trans (mem_dropRepeats c ps)

-- Two sorted lists without repeats that hold the same elements are the same list.
theorem eq_of_sorted_set :
    ∀ {l1 l2 : List CidV1}, l1.Pairwise (fun a b => cidLe a b = true) →
      l2.Pairwise (fun a b => cidLe a b = true) → l1.Nodup → l2.Nodup →
      (∀ c, c ∈ l1 ↔ c ∈ l2) → l1 = l2 := by
  -- By the first list.
  intro l1
  -- One element at a time.
  induction l1 with
  -- An empty list has the elements only of the empty list.
  | nil =>
    intro l2 _ _ _ _ same
    cases l2 with
    | nil => rfl
    | cons b s => exact absurd ((same b).mpr (by simp)) (by simp)
  -- A first element, then the rest.
  | cons a t ih =>
    -- The other list, sorted, with the same elements.
    intro l2 h1 h2 n1 n2 same
    -- It is not empty, since it holds `a`.
    cases l2 with
    -- Empty is impossible.
    | nil => exact absurd ((same a).mp (by simp)) (by simp)
    -- Its first element is `b`.
    | cons b s =>
      -- The two first elements are equal: each comes no later than the other.
      have hab : a = b := by
        -- Where `a` sits in the other list.
        rcases List.mem_cons.mp ((same a).mp (by simp)) with h | h
        -- It is its first element.
        · exact h
        -- It is further on; then look where `b` sits in the first list.
        · rcases List.mem_cons.mp ((same b).mpr (by simp)) with h' | h'
          -- `b` is the first list's first element.
          · exact h'.symm
          -- Both are further on: `a` comes no later than `b` and `b` no later than `a`.
          · exact cidLe_antisymm a b ((List.pairwise_cons.mp h1).1 b h')
              ((List.pairwise_cons.mp h2).1 a h)
      -- Use one name for the first element.
      subst hab
      -- Neither rest holds it, so the rests hold the same elements.
      have m1 := List.nodup_cons.mp n1
      have m2 := List.nodup_cons.mp n2
      have hts : ∀ c, c ∈ t ↔ c ∈ s := by
        intro c
        constructor
        · intro hc
          -- `c` is not `a`, so in the other list it is further on.
          rcases List.mem_cons.mp ((same c).mp (List.mem_cons.mpr (Or.inr hc))) with e | e
          · exact absurd (e ▸ hc) m1.1
          · exact e
        · intro hc
          -- The same, the other way round.
          rcases List.mem_cons.mp ((same c).mpr (List.mem_cons.mpr (Or.inr hc))) with e | e
          · exact absurd (e ▸ hc) m2.1
          · exact e
      -- And so they are the same list.
      rw [ih (List.pairwise_cons.mp h1).2 (List.pairwise_cons.mp h2).2 m1.2 m2.2 hts]

-- The same set of parents, in any order and however often each was listed, gives one list.
theorem sortParents_set_eq {ps qs : List CidV1} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    sortParents ps = sortParents qs :=
  -- Both are sorted, have no repeats, and hold the same parents.
  eq_of_sorted_set (sortParents_sorted ps) (sortParents_sorted qs)
    (sortParents_nodup ps) (sortParents_nodup qs)
    (fun c => (mem_sortParents c ps).trans ((same c).trans (mem_sortParents c qs).symm))

-- Sorting sorted parents changes nothing.
theorem sortParents_idem (ps : List CidV1) : sortParents (sortParents ps) = sortParents ps :=
  -- They hold the same parents.
  sortParents_set_eq (fun c => mem_sortParents c ps)

/-! ## DAG-CBOR, at the level needed -/

-- Whether bytes are valid UTF-8, read one at a time. `need` is how many more bytes the current
-- character has, and the next of them must lie between `lo` and `hi`.
def utf8From (need lo hi : Nat) : Bytes → Bool
  -- The end: no character may be cut short.
  | [] => decide (need = 0)
  | b :: rest =>
    -- Inside a character: the byte must be in range, and later ones are 0x80 to 0xBF.
    if 0 < need then decide (lo ≤ b ∧ b ≤ hi) && utf8From (need - 1) 0x80 0xBF rest
    -- A character of one byte.
    else if b < 0x80 then utf8From 0 0x80 0xBF rest
    -- Of two bytes. 0x80 to 0xC1 start none.
    else if 0xC2 ≤ b ∧ b ≤ 0xDF then utf8From 1 0x80 0xBF rest
    -- Of three: after 0xE0 a small second byte would be a longer form than needed, and after
    -- 0xED a large one would be a surrogate.
    else if b = 0xE0 then utf8From 2 0xA0 0xBF rest
    else if b = 0xED then utf8From 2 0x80 0x9F rest
    else if 0xE1 ≤ b ∧ b ≤ 0xEF then utf8From 2 0x80 0xBF rest
    -- Of four: the same after 0xF0, and after 0xF4 nothing past the last character, U+10FFFF.
    else if b = 0xF0 then utf8From 3 0x90 0xBF rest
    else if 0xF1 ≤ b ∧ b ≤ 0xF3 then utf8From 3 0x80 0xBF rest
    else if b = 0xF4 then utf8From 3 0x80 0x8F rest
    -- No other byte starts a character.
    else false

-- Whether a row of bytes is valid UTF-8.
def isUtf8 (b : Bytes) : Bool := utf8From 0 0x80 0xBF b

-- A text, as its UTF-8 bytes: a Rust `String`.
abbrev Text := { b : Bytes // isUtf8 b = true }

-- GREEN: "é" (0xC3 0xA9), "€" and "😀" are texts, so a key need not be ASCII.
theorem green_non_ascii_text :
    isUtf8 [0xC3, 0xA9] = true ∧ isUtf8 [0xE2, 0x82, 0xAC] = true ∧
      isUtf8 [0xF0, 0x9F, 0x98, 0x80] = true := by decide

-- RED: the byte 0xFF alone is no text, so no map has it as a key: the writer takes only a
-- `String`, and the reader refuses it.
theorem red_invalid_utf8_key : isUtf8 [0xFF] = false := by decide

-- A byte string: a Rust `Vec<u8>`, each byte below 256.
abbrev ByteStr := { b : Bytes // b.all (fun x => decide (x < 256)) = true }

-- A finite 64-bit float, as its 64 bits: the 11 exponent bits are not all ones. DAG-CBOR has no
-- NaN and no infinity, and writes every float in 64 bits. A JSON number in a view's output may be
-- any of these, `-0.0` included.
abbrev FiniteBits := { bits : U64 // bits.val / 2 ^ 52 % 2 ^ 11 ≠ 2047 }

-- The bits of `-0.0`: the sign bit alone, 2^63.
def negZeroBits : Nat := 9223372036854775808

-- A float a view block holds: finite, and never `-0.0`, which DAG-CBOR forbids and
-- `serde_ipld_dagcbor`'s decoder refuses.
abbrev Float64 := { bits : U64 // bits.val / 2 ^ 52 % 2 ^ 11 ≠ 2047 ∧ bits.val ≠ negZeroBits }

-- `-0.0`, as a finite float a JSON number can be.
def negZero : FiniteBits := ⟨⟨negZeroBits, by decide⟩, by decide⟩

-- `0.0`, as finite bits: all 64 bits zero.
def posZeroBits : FiniteBits := ⟨0, by decide⟩

-- `0.0`, as a float a view block holds.
def zero : Float64 := ⟨0, by decide⟩

-- Writing a JSON number into a view's output: `-0.0` becomes `0.0`, every other float is kept.
def writeFloat (f : FiniteBits) : Float64 :=
  -- `-0.0` is written as `0.0`.
  if h : f.val.val = negZeroBits then zero
  -- Any other finite float is already one a block holds.
  else ⟨f.val, f.property, h⟩

-- The bits a block's float has, as finite bits.
def Float64.bits (f : Float64) : FiniteBits := ⟨f.val, f.property.1⟩

-- Whether finite bits are a zero: every bit but the sign bit is zero.
def isZero (f : FiniteBits) : Bool := decide (f.val.val % 9223372036854775808 = 0)

-- Two finite floats are the same number: the same bits, or both zeros (`0.0 = -0.0`).
def sameNumber (a b : FiniteBits) : Prop := a = b ∨ (isZero a = true ∧ isZero b = true)

-- Writing a float a block already holds keeps it as it is.
theorem writeFloat_keeps (f : Float64) : writeFloat f.bits = f := by
  -- Its bits are not `-0.0`'s, so the second branch keeps them.
  simp [writeFloat, Float64.bits, f.property.2]

-- What is written is the same number as what was given: nothing but the sign of a zero changes.
theorem writeFloat_same_number (f : FiniteBits) : sameNumber f (writeFloat f).bits := by
  -- Either it was `-0.0`, or it was kept.
  unfold writeFloat
  split
  -- `-0.0` became `0.0`: both are zeros.
  · rename_i h
    -- Not the same bits, but both zeros.
    right
    -- 2^63 and 0 are both multiples of 2^63.
    simp [isZero, zero, Float64.bits, h, negZeroBits]
  -- Kept: the same bits.
  · left
    -- Nothing changed.
    rfl

-- A zero is `0.0` or `-0.0`: the only bits below 2^64 that are a multiple of 2^63.
theorem isZero_cases (f : FiniteBits) (hz : isZero f = true) :
    f.val.val = 0 ∨ f.val.val = negZeroBits := by
  -- The bits are below 2^64, and a multiple of 2^63.
  have hlt := f.val.isLt
  simp only [isZero, decide_eq_true_eq] at hz
  -- So they are 0 or 2^63.
  unfold negZeroBits
  omega

-- Writing a zero gives `0.0`, whichever zero it was.
theorem writeFloat_zero (f : FiniteBits) (hz : isZero f = true) : writeFloat f = zero := by
  -- It is `0.0` or `-0.0`.
  unfold writeFloat
  split
  -- `-0.0`: written as `0.0`.
  · rfl
  -- `0.0`: kept, and it is `0.0`.
  · rename_i h
    -- A zero is `0.0` or `-0.0`.
    rcases isZero_cases f hz with e | e
    -- `0.0`: its bits are `zero`'s.
    · exact Subtype.ext (Fin.ext e)
    -- `-0.0` took the first branch, not this one.
    · exact absurd e h

-- One number, one float written: two finite floats that are the same number are written alike,
-- so an output's bytes, and its CID, do not depend on the sign of a zero.
theorem writeFloat_one_form {a b : FiniteBits} (h : sameNumber a b) : writeFloat a = writeFloat b := by
  -- The same bits, or both zeros.
  rcases h with e | ⟨za, zb⟩
  -- The same bits: written alike.
  · rw [e]
  -- Both zeros: both written as `0.0`.
  · rw [writeFloat_zero a za, writeFloat_zero b zb]

-- A CBOR value: what a DAG-CBOR block is made of.
inductive Cbor where
  -- An unsigned integer, of 64 bits: DAG-CBOR has no larger one.
  | uint (n : U64)
  -- The negative integer `-1 - n`, down to the lowest `i64`: a document's integer is an `i64`.
  | nint (n : Fin (2 ^ 63))
  -- A float.
  | float (f : Float64)
  -- True or false.
  | bool (b : Bool)
  -- A text: a string, or a time written as one.
  | text (t : Text)
  -- A byte string.
  | bytes (b : ByteStr)
  -- A CID, as tag 42.
  | cid (c : CidV1)
  -- Null.
  | null
  -- An array.
  | array (items : List Cbor)
  -- A map from text keys to values, in the order written.
  | map (entries : List (Text × Cbor))

-- The map keys, as their ASCII bytes.
-- "key"
def kKey : Text := ⟨[107, 101, 121], by decide⟩
-- "kind"
def kKind : Text := ⟨[107, 105, 110, 100], by decide⟩
-- "root"
def kRoot : Text := ⟨[114, 111, 111, 116], by decide⟩
-- "view"
def kView : Text := ⟨[118, 105, 101, 119], by decide⟩
-- "count"
def kCount : Text := ⟨[99, 111, 117, 110, 116], by decide⟩
-- "group"
def kGroup : Text := ⟨[103, 114, 111, 117, 112], by decide⟩
-- "index"
def kIndex : Text := ⟨[105, 110, 100, 101, 120], by decide⟩
-- "output"
def kOutput : Text := ⟨[111, 117, 116, 112, 117, 116], by decide⟩
-- "parents"
def kParents : Text := ⟨[112, 97, 114, 101, 110, 116, 115], by decide⟩
-- "priority"
def kPriority : Text := ⟨[112, 114, 105, 111, 114, 105, 116, 121], by decide⟩

-- DAG-CBOR's canonical key order: a shorter key first, then bytewise.
def keyBefore (a b : Text) : Bool :=
  -- Shorter first; equal length, then smaller bytes first.
  decide (a.val.length < b.val.length) ||
    (decide (a.val.length = b.val.length) && lexLe a.val b.val && !decide (a = b))

-- Each key comes strictly before the next.
def inOrder : List Text → Bool
  -- Fewer than two keys: in order.
  | [] => true
  -- One key: in order.
  | [_] => true
  -- Compare the first two, then go on.
  | a :: b :: rest => keyBefore a b && inOrder (b :: rest)

-- The header's keys, in the order the writer writes them.
def headerKeys : List Text := [kKey, kKind, kRoot, kView, kCount, kParents, kPriority]

-- The view item's keys, in the order the writer writes them.
def itemKeys : List Text := [kView, kGroup, kIndex, kOutput]

-- The header's keys are in DAG-CBOR's canonical order.
theorem headerKeys_canonical : inOrder headerKeys = true := by decide

-- The view item's keys are in DAG-CBOR's canonical order.
theorem itemKeys_canonical : inOrder itemKeys = true := by decide

-- Look a key up in a map's entries: the first entry with that key.
def field (k : Text) : List (Text × Cbor) → Option Cbor
  -- Not there.
  | [] => none
  -- This entry, or a later one.
  | (k', v) :: rest => if k' = k then some v else field k rest

mutual
-- A canonical CBOR value: every map in it, at any depth, has its keys in DAG-CBOR's order,
-- none twice. These are the values whose bytes the codec reads back as written.
def Canonical : Cbor → Bool
  -- A number: canonical.
  | .uint _ => true
  | .nint _ => true
  | .float _ => true
  -- True or false: canonical.
  | .bool _ => true
  -- A text: canonical.
  | .text _ => true
  -- A byte string: canonical.
  | .bytes _ => true
  -- A CID: canonical.
  | .cid _ => true
  -- Null: canonical.
  | .null => true
  -- An array: each item canonical.
  | .array items => canonicalAll items
  -- A map: keys in order, each value canonical.
  | .map es => inOrder (es.map Prod.fst) && canonicalEntries es
-- Every value in a list is canonical.
def canonicalAll : List Cbor → Bool
  -- None: all canonical.
  | [] => true
  -- The first, then the rest.
  | v :: rest => Canonical v && canonicalAll rest
-- Every value in a map's entries is canonical.
def canonicalEntries : List (Text × Cbor) → Bool
  -- None: all canonical.
  | [] => true
  -- The first value, then the rest.
  | (_, v) :: rest => Canonical v && canonicalEntries rest
end

mutual
-- A value with no map key twice: every map in it, at any depth, names each key once,
-- in any order. Only maps can break this.
def NoDupKeys : Cbor → Bool
  -- A number: no map.
  | .uint _ => true
  | .nint _ => true
  | .float _ => true
  -- True or false: no map.
  | .bool _ => true
  -- A text: no map.
  | .text _ => true
  -- A byte string: no map.
  | .bytes _ => true
  -- A CID: no map.
  | .cid _ => true
  -- Null: no map.
  | .null => true
  -- An array: each item has no key twice.
  | .array items => noDupAll items
  -- A map: its keys all differ, and each value has no key twice.
  | .map es => decide (es.map Prod.fst).Nodup && noDupEntries es
-- Every value in a list has no map key twice.
def noDupAll : List Cbor → Bool
  -- None: true.
  | [] => true
  -- The first, then the rest.
  | v :: rest => NoDupKeys v && noDupAll rest
-- Every value in a map's entries has no map key twice.
def noDupEntries : List (Text × Cbor) → Bool
  -- None: true.
  | [] => true
  -- The first value, then the rest.
  | (_, v) :: rest => NoDupKeys v && noDupEntries rest
end

-- An array of CIDs is canonical.
theorem canonicalAll_cids (ps : List CidV1) : canonicalAll (ps.map .cid) = true := by
  -- One CID at a time.
  induction ps with
  -- No CIDs.
  | nil => simp [canonicalAll]
  -- A CID, then the rest.
  | cons c ps ih => simp [canonicalAll, Canonical, ih]

-- A value that must be an unsigned integer.
def asUint : Cbor → Option U64
  -- It is.
  | .uint n => some n
  -- It is not.
  | _ => none

-- A value that must be a byte string.
def asBytes : Cbor → Option ByteStr
  -- It is.
  | .bytes b => some b
  -- It is not.
  | _ => none

-- A value that must be a CID.
def asCid : Cbor → Option CidV1
  -- It is.
  | .cid c => some c
  -- It is not.
  | _ => none

-- A value that must be a CID or null.
def asRoot : Cbor → Option (Option CidV1)
  -- Null: an empty member tree.
  | .null => some none
  -- A CID: the member tree's root.
  | .cid c => some (some c)
  -- Anything else.
  | _ => none

-- A list of values that must all be CIDs.
def asCids : List Cbor → Option (List CidV1)
  -- No values.
  | [] => some []
  -- The first must be a CID, and so must the rest.
  | x :: xs =>
    match asCid x, asCids xs with
    -- Both are.
    | some c, some cs => some (c :: cs)
    -- One is not.
    | _, _ => none

-- A list of CIDs written as CBOR reads back.
theorem asCids_map (ps : List CidV1) : asCids (ps.map .cid) = some ps := by
  -- One CID at a time.
  induction ps with
  -- No CIDs.
  | nil => rfl
  -- A first CID, then the rest.
  | cons p ps ih => simp [asCids, asCid, ih]

-- A value that must be an array of CIDs.
def asCidArray : Cbor → Option (List CidV1)
  -- An array: each item a CID.
  | .array xs => asCids xs
  -- Anything else.
  | _ => none

/-! ## The input group header -/

-- An input group header, as a logical block.
structure Header where
  -- The kind tag.
  kind : U64
  -- The key bytes the grouping ID hashes: for `groupBy` and lens `Fn` groups, themselves a
  -- 32-byte hash of the values (`ViewGroupingId.keyBytes`).
  key : ByteStr
  -- Its height in the group's history.
  priority : U64
  -- How many view items it has.
  count : U64
  -- The versions it follows, in whatever order they arrived; the block lists each once.
  parents : List CidV1
  -- Its member tree's root, or none for an empty tree.
  root : Option CidV1
  -- Its view definition.
  view : CidV1

-- A root as CBOR: null or a CID.
def rootCbor : Option CidV1 → Cbor
  -- No tree: null.
  | none => .null
  -- A tree: its root's CID.
  | some c => .cid c

-- A root written as CBOR reads back.
theorem asRoot_rootCbor (r : Option CidV1) : asRoot (rootCbor r) = some r := by
  -- Null or a CID.
  cases r <;> rfl

-- The header as a DAG-CBOR map, fields in canonical key order.
def Header.toCbor (h : Header) : Cbor :=
  -- Key, kind, root, view, count, parents, priority.
  .map [(kKey, .bytes h.key), (kKind, .uint h.kind), (kRoot, rootCbor h.root), (kView, .cid h.view),
    (kCount, .uint h.count), (kParents, .array (h.parents.map .cid)), (kPriority, .uint h.priority)]

-- The header written lists its keys in canonical order.
theorem header_writes_headerKeys (h : Header) :
    (match h.toCbor with | .map es => es.map Prod.fst | _ => []) = headerKeys := rfl

-- Read a header from a CBOR map, field by field, as a lenient DAG-CBOR reader would:
-- by key, in any order.
def Header.ofCbor : Cbor → Option Header
  -- A map: read each field by its key.
  | .map es =>
    match (field kKey es).bind asBytes, (field kKind es).bind asUint,
        (field kRoot es).bind asRoot, (field kView es).bind asCid,
        (field kCount es).bind asUint, (field kParents es).bind asCidArray,
        (field kPriority es).bind asUint with
    -- Every field present and of the right type.
    | some key, some kind, some root, some view, some count, some parents, some priority =>
      some ⟨kind, key, priority, count, parents, root, view⟩
    -- A field missing or of the wrong type.
    | _, _, _, _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A written header reads back.
theorem Header.ofCbor_toCbor (h : Header) : Header.ofCbor h.toCbor = some h := by
  -- Name the header's fields.
  obtain ⟨kind, key, priority, count, parents, root, view⟩ := h
  -- Look each field up and read it.
  simp [Header.toCbor, Header.ofCbor, field, kKey, kKind, kRoot, kView, kCount, kParents,
    kPriority, asBytes, asUint, asCid, asCidArray, asRoot_rootCbor, asCids_map]

-- Two headers written as the same CBOR are the same header.
theorem Header.toCbor_inj {a b : Header} (e : a.toCbor = b.toCbor) : a = b := by
  -- Read both back.
  have ha := Header.ofCbor_toCbor a
  -- The second reads back to `b`.
  rw [e, Header.ofCbor_toCbor b] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

-- A root written as CBOR is canonical.
theorem rootCbor_canonical (r : Option CidV1) : Canonical (rootCbor r) = true := by
  -- Null or a CID.
  cases r <;> simp [rootCbor, Canonical]

-- The writer's map of any header is canonical: its keys are `headerKeys`, in order, and
-- every value in it is a number, bytes, a CID, null or an array of CIDs.
theorem Header.toCbor_canonical (h : Header) : Canonical h.toCbor = true := by
  -- The keys are in order.
  have hk := headerKeys_canonical
  -- Unfold the map, its keys and its values.
  simp only [headerKeys] at hk
  simp [Header.toCbor, Canonical, canonicalEntries, hk, rootCbor_canonical, canonicalAll_cids]

-- The canonical form of a header: its parents each once, sorted by binary bytes.
def canon (h : Header) : Header := { h with parents := sortParents h.parents }

-- Putting a canonical header in canonical form changes nothing.
theorem canon_canon (h : Header) : canon (canon h) = canon h := by
  -- Only the parents change, and sorting them twice is sorting them once.
  simp [canon, sortParents_idem]

section
-- DAG-CBOR's byte codec, as parameters: `deser` reads back what `ser` wrote of a `Canonical`
-- value (`hser` below); of any other value nothing is promised.
variable (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)

-- The writer: the canonical form, as DAG-CBOR bytes.
def encodeHeader (h : Header) : Bytes := ser (canon h).toCbor

-- The lenient reader: any bytes `deser` takes, read field by field.
def decodeHeader (b : Bytes) : Option Header := (deser b).bind Header.ofCbor

-- The receiver: decode, re-encode, and accept only if the bytes match exactly.
def acceptHeader (b : Bytes) : Option Header :=
  -- Decode first.
  match decodeHeader deser b with
  -- Decoded: keep it only if it re-encodes to the same bytes.
  | some h => if encodeHeader ser h = b then some h else none
  -- Not even decodable.
  | none => none

-- The writer's bytes depend only on which parents there are, not on their order or repeats.
theorem encodeHeader_parents_set (h : Header) {ps qs : List CidV1} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    encodeHeader ser { h with parents := ps } = encodeHeader ser { h with parents := qs } := by
  -- Both write their parents as one and the same list.
  simp only [encodeHeader, canon, sortParents_set_eq same]

-- So the header's CID does not depend on them either: whoever merges the same heads names
-- the merge with the same CID. (`cidOf` builds the CIDv1 of DAG-CBOR bytes.)
theorem cid_parents_set {Digest : Type} (cidOf : Bytes → Digest) (h : Header)
    {ps qs : List CidV1} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    cidOf (encodeHeader ser { h with parents := ps }) = cidOf (encodeHeader ser { h with parents := qs }) := by
  -- Same bytes, same CID.
  rw [encodeHeader_parents_set ser h same]

-- What the DAG-CBOR codec gives: reading back what was written, for a canonical value.
-- Nothing is promised for a map written out of order: the real writer sorts its keys.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

include hser in
-- `ser` never writes two canonical values as the same bytes.
theorem ser_inj {a b : Cbor} (ca : Canonical a = true) (cb : Canonical b = true)
    (e : ser a = ser b) : a = b := by
  -- Read both back.
  have ha := hser a ca
  -- The second reads back to `b`.
  rw [e, hser b cb] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

include hser in
-- Decoding the writer's bytes gives the canonical header.
theorem decodeHeader_encodeHeader (h : Header) :
    decodeHeader deser (encodeHeader ser h) = some (canon h) := by
  -- The codec reads back the map, and the map reads back the header.
  simp [decodeHeader, encodeHeader, hser _ (Header.toCbor_canonical _), Header.ofCbor_toCbor]

include hser in
-- The receiver accepts the writer's bytes.
theorem acceptHeader_encodeHeader (h : Header) :
    acceptHeader ser deser (encodeHeader ser h) = some (canon h) := by
  -- The canonical header re-encodes to the same bytes.
  have hsame : encodeHeader ser (canon h) = encodeHeader ser h := by
    -- Its canonical form is itself.
    simp only [encodeHeader, canon_canon]
  -- Decode first.
  unfold acceptHeader
  -- The bytes decode to the canonical header.
  rw [decodeHeader_encodeHeader ser deser hser h]
  -- And the check passes.
  simp [hsame]

include hser in
-- The receiver accepts only the canonical encoding of a canonical header.
theorem acceptHeader_canonical {b : Bytes} {h : Header} (ha : acceptHeader ser deser b = some h) :
    b = encodeHeader ser h ∧ canon h = h := by
  -- Unfold the receiver's steps.
  unfold acceptHeader at ha
  -- See what the bytes decoded to.
  cases hd : decodeHeader deser b with
  -- Not decodable: nothing was accepted.
  | none => simp [hd] at ha
  -- Decoded to some header `g`.
  | some g =>
    -- Look at the re-encode check.
    simp only [hd] at ha
    -- It passed, and the accepted header is `g`.
    by_cases hc : encodeHeader ser g = b
    -- Passed.
    · rw [if_pos hc] at ha
      -- So `g` is `h`.
      have hg : g = h := Option.some.inj ha
      -- Speak of `g` from now on.
      rw [← hg]
      -- The bytes are the re-encoding, and decoding them gives the canonical form.
      refine ⟨hc.symm, ?_⟩
      -- Decoding the re-encoding gives the canonical form of `g`.
      have hdd := decodeHeader_encodeHeader ser deser hser g
      -- But those bytes are `b`, which decoded to `g`.
      rw [hc, hd] at hdd
      -- So `g` is its own canonical form.
      exact (Option.some.inj hdd).symm
    -- Failed: nothing was accepted.
    · rw [if_neg hc] at ha
      -- Contradiction.
      simp at ha

include hser in
-- Bytes whose parents are not in the written form, out of order or repeated, are refused,
-- though they decode.
theorem acceptHeader_rejects_unsorted (h : Header) (hu : canon h ≠ h) :
    acceptHeader ser deser (ser h.toCbor) = none := by
  -- They decode to `h` itself.
  have hd : decodeHeader deser (ser h.toCbor) = some h := by
    -- The codec reads back the map, and the map reads back `h`.
    simp [decodeHeader, hser _ (Header.toCbor_canonical _), Header.ofCbor_toCbor]
  -- The re-encoding is different bytes: it writes the sorted parents.
  have hc : encodeHeader ser h ≠ ser h.toCbor := by
    -- Equal bytes would mean equal headers.
    intro e
    -- Same bytes, same CBOR, same header.
    exact hu (Header.toCbor_inj
      (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e))
  -- So the check fails.
  simp [acceptHeader, hd, hc]

include hser in
-- Bytes that list a parent twice are refused, even in sorted order.
theorem acceptHeader_rejects_repeated (h : Header) (hr : ¬ h.parents.Nodup) :
    acceptHeader ser deser (ser h.toCbor) = none := by
  -- The canonical form lists each parent once, so `h` is not its own canonical form.
  apply acceptHeader_rejects_unsorted ser deser hser h
  intro e
  -- If it were, its parents would have no repeats.
  apply hr
  rw [← e]
  exact sortParents_nodup h.parents

include hser in
-- Any two accepted byte forms of one logical block, its parents in any order, are the same bytes.
theorem accepted_same_content_same_bytes {b1 b2 : Bytes} {h1 h2 : Header}
    (a1 : acceptHeader ser deser b1 = some h1) (a2 : acceptHeader ser deser b2 = some h2)
    (same : canon h1 = canon h2) : b1 = b2 := by
  -- Each accepted form is the canonical encoding of its header.
  rw [(acceptHeader_canonical ser deser hser a1).1, (acceptHeader_canonical ser deser hser a2).1]
  -- Which is the encoding of the canonical form, the same for both.
  simp only [encodeHeader, same]

include hser in
-- Two headers with one CID are one canonical header, unless their own bytes are two different
-- rows that the hash gives one digest.
theorem cid_names_one_header {Digest : Type} (sha : Bytes → Digest) {h1 h2 : Header}
    (hsha : ¬ Collide sha (encodeHeader ser h1) (encodeHeader ser h2))
    (e : sha (encodeHeader ser h1) = sha (encodeHeader ser h2)) : canon h1 = canon h2 :=
  -- Same hash, same bytes, same CBOR, same canonical header.
  Header.toCbor_inj
    (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _)
      (eq_of_not_collide hsha e))

-- A header whose fields are written in reverse key order: not canonical bytes.
def Header.toCborReversed (h : Header) : Cbor :=
  -- The same entries as `toCbor`, last key first.
  .map [(kPriority, .uint h.priority), (kParents, .array (h.parents.map .cid)), (kCount, .uint h.count),
    (kView, .cid h.view), (kRoot, rootCbor h.root), (kKind, .uint h.kind), (kKey, .bytes h.key)]

-- The reversed map is not canonical: its keys run backwards. The codec promises nothing
-- for it, and our writer never writes it (it would sort the keys back).
theorem Header.toCborReversed_not_canonical (h : Header) : Canonical h.toCborReversed = false := by
  -- The first two keys, "priority" then "parents", are out of order.
  simp [Header.toCborReversed, Canonical, inOrder, keyBefore, kPriority, kParents]

include hser in
-- RED (no re-encode check): wire bytes `rev` that a peer wrote by hand, holding the header's
-- fields in reverse key order, which a lenient reader takes as that map (`hrev`), decode to
-- the same header, and are not the writer's bytes. A receiver that only decoded would store
-- one header under a second CID.
-- This is conditional on purpose: `hrev` says the decoder is lenient about key order, a fact
-- about the real DAG-CBOR library that no toy codec here could witness. A strict decoder
-- satisfies `hser` and no `rev` satisfies `hrev`; then nothing reaches the bug, and the
-- re-encode check costs nothing. Whether `serde_ipld_dagcbor` takes such bytes is checked
-- against the real library by the receiver's unit test (`refuses_fields_in_another_order`,
-- `crates/foundation/defra-core/src/view_block/tests/header.rs`), with a hand-written fixture
-- of the header's keys in reverse order: the writer's bytes accepted, the reversed refused.
theorem red_reordered_fields_decode (h : Header) (hc : canon h = h) (rev : Bytes)
    (hrev : deser rev = some h.toCborReversed) :
    decodeHeader deser rev = some h ∧ rev ≠ encodeHeader ser h := by
  -- Two parts.
  constructor
  -- The lenient reader finds every field by its key, in any order.
  · obtain ⟨kind, key, priority, count, parents, root, view⟩ := h
    -- Look each field up in the reversed map.
    simp [decodeHeader, hrev, Header.toCborReversed, Header.ofCbor, field, kKey,
      kKind, kRoot, kView, kCount, kParents, kPriority, asBytes, asUint, asCid, asCidArray,
      asRoot_rootCbor, asCids_map]
  -- The bytes differ from the writer's: those read back as the canonical map.
  · intro e
    -- The writer's bytes are the canonical map's, `h` being canonical.
    rw [encodeHeader, hc] at e
    -- Reading the writer's bytes gives the canonical map back.
    have hw := hser _ (Header.toCbor_canonical h)
    -- But they are `rev`, which reads as the reversed map.
    rw [← e, hrev] at hw
    -- The two maps differ: the first key is "priority" in one and "key" in the other.
    simp [Header.toCborReversed, Header.toCbor, kKey, kPriority] at hw

include hser in
-- And the receiver refuses those reversed bytes, while it accepts the writer's
-- (`acceptHeader_encodeHeader`). This holds for a strict decoder too: one that refuses the
-- bytes leaves the receiver nothing to decode.
theorem acceptHeader_rejects_reordered (h : Header) (hc : canon h = h) (rev : Bytes)
    (hrev : deser rev = some h.toCborReversed) :
    acceptHeader ser deser rev = none := by
  -- They decode to `h`, but re-encode to other bytes.
  have hr := red_reordered_fields_decode ser deser hser h hc rev hrev
  -- So the check fails.
  simp [acceptHeader, hr.1, Ne.symm hr.2]

-- RED (no sort): an encoder that writes the parents in arrival order.
def encodeHeaderNoSort (h : Header) : Bytes := ser h.toCbor

include hser in
-- It writes two different byte forms for one merge whose two parents arrived in different orders.
theorem red_unsorted_encoder_order_dependent (h : Header) {c d : CidV1} (hcd : c ≠ d) :
    encodeHeaderNoSort ser { h with parents := [c, d] } ≠ encodeHeaderNoSort ser { h with parents := [d, c] } := by
  -- Equal bytes would mean equal headers.
  intro e
  -- Same bytes, same CBOR, same header.
  have hh := Header.toCbor_inj
    (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e)
  -- Equal headers have equal parent lists.
  have hp := congrArg Header.parents hh
  -- Their first parents are equal, so `c` is `d`, which it is not.
  exact hcd (List.cons.inj hp).1

-- RED (sort only): an encoder that sorts the parents and keeps repeats.
def encodeHeaderSortOnly (h : Header) : Bytes :=
  ser { h with parents := h.parents.mergeSort cidLe }.toCbor

include hser in
-- One parent listed once and listed twice are both already sorted, so each is the encoder's own
-- output and a receiver that re-encodes with it takes both, and the bytes differ: one set of
-- parents under two CIDs. The real writer gives both the same bytes.
theorem red_sort_only_takes_repeats (h : Header) (c : CidV1) :
    encodeHeaderSortOnly ser { h with parents := [c] } = ser { h with parents := [c] }.toCbor ∧
    encodeHeaderSortOnly ser { h with parents := [c, c] } = ser { h with parents := [c, c] }.toCbor ∧
    ser { h with parents := [c] }.toCbor ≠ ser { h with parents := [c, c] }.toCbor ∧
    encodeHeader ser { h with parents := [c] } = encodeHeader ser { h with parents := [c, c] } := by
  -- A CID comes no later than itself.
  have hcc : cidLe c c = true := by simpa using cidLe_total c c
  -- So both lists are sorted already, and sorting leaves them alone.
  have s1 : [c].mergeSort cidLe = [c] := List.mergeSort_of_sorted (by simp)
  have s2 : [c, c].mergeSort cidLe = [c, c] := List.mergeSort_of_sorted (by simp [hcc])
  refine ⟨by simp only [encodeHeaderSortOnly, s1], by simp only [encodeHeaderSortOnly, s2], ?_, ?_⟩
  · -- Equal bytes would mean equal headers, with equally many parents.
    intro e
    have hh := Header.toCbor_inj
      (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e)
    have hp := congrArg (fun x => x.parents.length) hh
    simp at hp
  · -- The same set of parents.
    exact encodeHeader_parents_set ser h (by simp)

end

/-! ## The view item -/

-- A view item, as a logical block.
structure ViewItem where
  -- Its group header's CID.
  group : CidV1
  -- Its output index.
  index : U64
  -- The output document: a DAG-CBOR map, as its entries. An empty document has none.
  output : List (Text × Cbor)
  -- Its view definition's CID.
  view : CidV1

-- The view item as a DAG-CBOR map, fields in canonical key order.
def ViewItem.toCbor (i : ViewItem) : Cbor :=
  -- View, group, index, output.
  .map [(kView, .cid i.view), (kGroup, .cid i.group), (kIndex, .uint i.index),
    (kOutput, .map i.output)]

-- The view item written lists its keys in canonical order.
theorem item_writes_itemKeys (i : ViewItem) :
    (match i.toCbor with | .map es => es.map Prod.fst | _ => []) = itemKeys := rfl

-- The writer's map of a view item is canonical when its output is: the keys are
-- `itemKeys`, in order, and the other values are CIDs and a number.
theorem ViewItem.toCbor_canonical (i : ViewItem) (ho : Canonical (.map i.output) = true) :
    Canonical i.toCbor = true := by
  -- The keys are in order.
  have hk := itemKeys_canonical
  -- Unfold the map, its keys and its values, the output left whole.
  simp only [itemKeys] at hk
  simp only [ViewItem.toCbor, Canonical.eq_def (.map [_, _, _, _]), canonicalEntries,
    List.map_cons, List.map_nil, hk, ho]
  simp [Canonical]

-- A value that must be a map: its entries.
def asMap : Cbor → Option (List (Text × Cbor))
  -- It is.
  | .map es => some es
  -- It is not.
  | _ => none

-- Read a view item from a CBOR map, field by field.
def ViewItem.ofCbor : Cbor → Option ViewItem
  -- A map: read each field by its key.
  | .map es =>
    match (field kView es).bind asCid, (field kGroup es).bind asCid,
        (field kIndex es).bind asUint, (field kOutput es).bind asMap with
    -- Every field present and of the right type.
    | some view, some group, some index, some output => some ⟨group, index, output, view⟩
    -- A field missing or of the wrong type.
    | _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A written view item reads back.
theorem ViewItem.ofCbor_toCbor (i : ViewItem) : ViewItem.ofCbor i.toCbor = some i := by
  -- Name the item's fields.
  obtain ⟨group, index, output, view⟩ := i
  -- Look each field up and read it.
  simp [ViewItem.toCbor, ViewItem.ofCbor, field, kView, kGroup, kIndex, kOutput, asCid, asUint,
    asMap]

-- Two view items written as the same CBOR are the same item.
theorem ViewItem.toCbor_inj {a b : ViewItem} (e : a.toCbor = b.toCbor) : a = b := by
  -- Read both back.
  have ha := ViewItem.ofCbor_toCbor a
  -- The second reads back to `b`.
  rw [e, ViewItem.ofCbor_toCbor b] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

-- RED: a map whose `output` is no map, such as the number 5, is no view item, though every
-- other field is right and its bytes may be canonical.
theorem ofCbor_rejects_non_map_output (group view : CidV1) (index : U64) (output : Cbor)
    (hm : asMap output = none) :
    ViewItem.ofCbor (.map [(kView, .cid view), (kGroup, .cid group), (kIndex, .uint index),
      (kOutput, output)]) = none := by
  -- The last field is of the wrong type.
  simp [ViewItem.ofCbor, field, kView, kGroup, kIndex, kOutput, asCid, asUint, hm]

-- A field's value in a canonical map is canonical.
theorem field_canonical (k : Text) : ∀ (es : List (Text × Cbor)) (v : Cbor),
    canonicalEntries es = true → field k es = some v → Canonical v = true
  -- No entries: no value.
  | [], _, _, h => by simp [field] at h
  | (k', w) :: rest, v, hc, h => by
    -- The first value is canonical, and so are the rest.
    simp only [canonicalEntries, Bool.and_eq_true] at hc
    simp only [field] at h
    split at h
    -- It is the first.
    · exact Option.some.inj h ▸ hc.1
    -- It is further on.
    · exact field_canonical k rest v hc.2 h

-- A value found in entries with no key twice in any value has no key twice either.
theorem field_noDup (k : Text) : ∀ (es : List (Text × Cbor)) (v : Cbor),
    noDupEntries es = true → field k es = some v → NoDupKeys v = true
  -- No entries: no value.
  | [], _, _, h => by simp [field] at h
  | (k', w) :: rest, v, hc, h => by
    -- The first value has no key twice, and nor do the rest.
    simp only [noDupEntries, Bool.and_eq_true] at hc
    simp only [field] at h
    split at h
    -- It is the first.
    · exact Option.some.inj h ▸ hc.1
    -- It is further on.
    · exact field_noDup k rest v hc.2 h

-- An item read from a value with no map key twice is written back with no map key twice: its
-- own four keys differ, and its output is a map found inside that value.
theorem ViewItem.ofCbor_noDup {v : Cbor} {i : ViewItem} (hd : NoDupKeys v = true)
    (h : ViewItem.ofCbor v = some i) : NoDupKeys i.toCbor = true := by
  -- Only a map holds an item.
  cases v with
  | map es =>
    -- Every value in it has no key twice.
    simp only [NoDupKeys, Bool.and_eq_true] at hd
    simp only [ViewItem.ofCbor] at h
    -- Every field was there.
    split at h
    · rename_i view group index output _ _ _ ho
      -- The output field held a map, and the item's output is its entries.
      cases hf : field kOutput es with
      | none => simp [hf] at ho
      | some o =>
        have hoc := field_noDup kOutput es o hd.2 hf
        cases o <;> simp [hf, asMap] at ho
        rw [← Option.some.inj h]
        -- The item's four keys differ, and its output map has no key twice.
        have hk : decide ([kView, kGroup, kIndex, kOutput].Nodup) = true := by decide
        simp only [ViewItem.toCbor, NoDupKeys, noDupEntries, List.map_cons, List.map_nil, hk,
          ← ho, Bool.true_and, Bool.and_true]
        -- What is left is that the output map has no key twice.
        simpa only [NoDupKeys] using hoc
    · simp at h
  | _ => simp [ViewItem.ofCbor] at h

-- An item read from a canonical value has a canonical output.
theorem ViewItem.ofCbor_canonical {v : Cbor} {i : ViewItem} (hc : Canonical v = true)
    (h : ViewItem.ofCbor v = some i) : Canonical (.map i.output) = true := by
  -- Only a map holds an item.
  cases v with
  | map es =>
    -- Every value in it is canonical.
    simp only [Canonical, Bool.and_eq_true] at hc
    simp only [ViewItem.ofCbor] at h
    -- Every field was there.
    split at h
    · rename_i view group index output _ _ _ ho
      -- The output field held a map, and the item's output is its entries.
      cases hf : field kOutput es with
      | none => simp [hf] at ho
      | some o =>
        have hoc := field_canonical kOutput es o hc.2 hf
        cases o <;> simp [hf, asMap] at ho
        rw [← Option.some.inj h]
        exact ho ▸ hoc
    · simp at h
  | _ => simp [ViewItem.ofCbor] at h

/-! ## Raw values: what bytes say before the strict decoder looks, `-0.0` included -/

-- A CBOR value as the bytes literally say it, before any check: a float is any finite one,
-- `-0.0` included. A lenient reader could hand such a value on; `Cbor` cannot hold it.
inductive RawCbor where
  -- An unsigned integer.
  | uint (n : U64)
  -- A negative integer.
  | nint (n : Fin (2 ^ 63))
  -- A float, any finite one, `-0.0` included.
  | float (f : FiniteBits)
  -- True or false.
  | bool (b : Bool)
  -- A text.
  | text (t : Text)
  -- A byte string.
  | bytes (b : ByteStr)
  -- A CID.
  | cid (c : CidV1)
  -- Null.
  | null
  -- An array.
  | array (items : List RawCbor)
  -- A map, in the order written.
  | map (entries : List (Text × RawCbor))

mutual
-- A block's value as raw: the same tree, each float given by its bits.
def embed : Cbor → RawCbor
  -- Numbers, texts and the rest: the same.
  | .uint n => .uint n
  | .nint n => .nint n
  -- A float: its bits, never `-0.0`'s.
  | .float f => .float f.bits
  | .bool b => .bool b
  | .text t => .text t
  | .bytes b => .bytes b
  | .cid c => .cid c
  | .null => .null
  -- An array: each item.
  | .array items => .array (embedAll items)
  -- A map: each value, keys as they are.
  | .map es => .map (embedEntries es)
-- Each value of a list, as raw.
def embedAll : List Cbor → List RawCbor
  -- None.
  | [] => []
  -- The first, then the rest.
  | v :: rest => embed v :: embedAll rest
-- Each value of a map's entries, as raw.
def embedEntries : List (Text × Cbor) → List (Text × RawCbor)
  -- None.
  | [] => []
  -- The first, then the rest.
  | (k, v) :: rest => (k, embed v) :: embedEntries rest
end

mutual
-- Whether a raw value holds `-0.0` anywhere, at any depth.
def hasNegZero : RawCbor → Bool
  -- A float: whether it is `-0.0`.
  | .float f => decide (f.val.val = negZeroBits)
  -- An array: in any item.
  | .array items => hasNegZeroAll items
  -- A map: in any value.
  | .map es => hasNegZeroEntries es
  -- Anything else holds no float.
  | _ => false
-- Whether any value of a list holds `-0.0`.
def hasNegZeroAll : List RawCbor → Bool
  -- None.
  | [] => false
  -- The first, or the rest.
  | v :: rest => hasNegZero v || hasNegZeroAll rest
-- Whether any value of a map's entries holds `-0.0`.
def hasNegZeroEntries : List (Text × RawCbor) → Bool
  -- None.
  | [] => false
  -- The first, or the rest.
  | (_, v) :: rest => hasNegZero v || hasNegZeroEntries rest
end

mutual
-- A block's value, as raw, holds no `-0.0` anywhere: its floats are all `Float64`s.
theorem hasNegZero_embed : ∀ v : Cbor, hasNegZero (embed v) = false
  -- A float: its bits are not `-0.0`'s.
  | .float f => by simp [embed, hasNegZero, Float64.bits, f.property.2]
  -- An array: none in any item.
  | .array items => by simp only [embed, hasNegZero]; exact hasNegZeroAll_embed items
  -- A map: none in any value.
  | .map es => by simp only [embed, hasNegZero]; exact hasNegZeroEntries_embed es
  -- The rest hold no float.
  | .uint _ | .nint _ | .bool _ | .text _ | .bytes _ | .cid _ | .null => rfl
-- No value of a list, as raw, holds `-0.0`.
theorem hasNegZeroAll_embed : ∀ vs : List Cbor, hasNegZeroAll (embedAll vs) = false
  -- None.
  | [] => rfl
  -- The first, then the rest.
  | v :: rest => by simp [embedAll, hasNegZeroAll, hasNegZero_embed v, hasNegZeroAll_embed rest]
-- No value of a map's entries, as raw, holds `-0.0`.
theorem hasNegZeroEntries_embed : ∀ es : List (Text × Cbor), hasNegZeroEntries (embedEntries es) = false
  -- None.
  | [] => rfl
  -- The first, then the rest.
  | (_, v) :: rest => by
    simp [embedEntries, hasNegZeroEntries, hasNegZero_embed v, hasNegZeroEntries_embed rest]
end

-- The 8 bytes after a DAG-CBOR float's head `0xfb`, read big-endian as the float's 64 bits.
def floatBits (b : Bytes) : Nat := b.foldl (fun acc x => acc * 256 + x) 0

-- The bytes `0x80 0x00 … 0x00` after `0xfb` are `-0.0`: only the sign bit is set.
theorem floatBits_neg_zero : floatBits [0x80, 0, 0, 0, 0, 0, 0, 0] = negZeroBits := by decide

-- The strict decoder's float check: `-0.0` is refused, any other finite float is a block's.
def strictFloat (f : FiniteBits) : Option Float64 :=
  -- `-0.0`: refused, as `serde_ipld_dagcbor`'s decoder refuses it.
  if h : f.val.val = negZeroBits then none
  -- Any other: kept.
  else some ⟨f.val, f.property, h⟩

-- The strict decoder refuses `-0.0`.
theorem strictFloat_neg_zero : strictFloat negZero = none := by
  -- Its bits are `-0.0`'s.
  simp [strictFloat, negZero]

section
-- DAG-CBOR's byte codec, as parameters.
variable (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)

-- The writer.
def encodeItem (i : ViewItem) : Bytes := ser i.toCbor

-- The lenient reader.
def decodeItem (b : Bytes) : Option ViewItem := (deser b).bind ViewItem.ofCbor

-- The receiver: decode, re-encode, and accept only an exact match.
def acceptItem (b : Bytes) : Option ViewItem :=
  -- Decode first.
  match decodeItem deser b with
  -- Decoded: keep it only if it re-encodes to the same bytes.
  | some i => if encodeItem ser i = b then some i else none
  -- Not decodable.
  | none => none

-- What the DAG-CBOR codec gives, first: reading back what was written, for a canonical value.
-- The real decoder does so only for a value that is not nested too deep; `ViewOutputDepth`
-- proves that every item whose output is within `MAX_OUTPUT_DEPTH` is one it reads back.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

-- And second: it writes canonical bytes only. Whatever value with no map key twice it is
-- given, it sorts the keys of every map in it, at any depth, so what it writes is some
-- canonical value's bytes. It does not remove a repeated key (`serde_ipld_dagcbor` 0.7's
-- `CollectMap::end` sorts its entries and writes them all), so this says nothing of a map
-- with a key twice; the writer never builds one, as a document's keys are unique.
variable (hsort : ∀ v, NoDupKeys v = true → ∃ w, Canonical w = true ∧ ser w = ser v)

-- And third: the reader never gives back a map with a key twice. `serde_ipld_dagcbor`'s
-- default decoder refuses a key that does not come after the one before (`UnorderedKey`), so
-- a repeated key is refused. The reader here may still take keys out of order: the receiver
-- does not rely on that check.
variable (hdup : ∀ b v, deser b = some v → NoDupKeys v = true)

include hser in
-- The receiver accepts the writer's bytes of an item whose output is canonical (the output
-- document as the writer writes it), and they decode to the item.
theorem acceptItem_encodeItem (i : ViewItem) (ho : Canonical (.map i.output) = true) :
    acceptItem ser deser (encodeItem ser i) = some i := by
  -- They decode to the item, which re-encodes to the same bytes.
  simp [acceptItem, decodeItem, encodeItem, hser _ (ViewItem.toCbor_canonical i ho),
    ViewItem.ofCbor_toCbor]

include hser in
-- GREEN: an output document with a text, a Boolean, a negative integer and a float round-trips:
-- `{"age": -1, "name": "John", "score": 0.5, "active": false}`.
theorem green_typed_output_round_trips (group view : CidV1) (index : U64) :
    let i : ViewItem := ⟨group, index,
      [(⟨[97, 103, 101], by decide⟩, .nint 0),
       (⟨[110, 97, 109, 101], by decide⟩, .text ⟨[74, 111, 104, 110], by decide⟩),
       (⟨[115, 99, 111, 114, 101], by decide⟩, .float ⟨0x3FE0000000000000, by decide⟩),
       (⟨[97, 99, 116, 105, 118, 101], by decide⟩, .bool false)], view⟩
    acceptItem ser deser (encodeItem ser i) = some i := by
  -- Its keys are in order, and every value in it is canonical.
  intro i
  exact acceptItem_encodeItem ser deser hser i
    (by simp [i, Canonical, canonicalEntries, inOrder, keyBefore])

include hser in
-- GREEN: an output holding `-0.0` is written with `0.0`, and the receiver reads `0.0` back:
-- `{"score": -0.0}` is stored as `{"score": 0.0}`.
theorem green_neg_zero_written_as_zero (group view : CidV1) (index : U64) :
    acceptItem ser deser
        (encodeItem ser ⟨group, index, [(⟨[115, 99, 111, 114, 101], by decide⟩, .float (writeFloat negZero))], view⟩)
      = some ⟨group, index, [(⟨[115, 99, 111, 114, 101], by decide⟩, .float zero)], view⟩ := by
  -- `-0.0` is written as `0.0`.
  have hw : writeFloat negZero = zero := by simp [writeFloat, negZero]
  -- So the item holds `0.0`, and a one-key output is canonical.
  rw [hw]
  exact acceptItem_encodeItem ser deser hser _ (by simp [Canonical, canonicalEntries, inOrder])

include hser in
-- GREEN: an item with an empty output document round-trips.
theorem green_empty_output_round_trips (group view : CidV1) (index : U64) :
    acceptItem ser deser (encodeItem ser ⟨group, index, [], view⟩)
      = some ⟨group, index, [], view⟩ :=
  -- An empty map is canonical.
  acceptItem_encodeItem ser deser hser _ (by simp [Canonical, canonicalEntries, inOrder])

include hser hsort hdup in
-- The receiver accepts only the writer's bytes of what it accepted, and the output document in
-- them is canonical: every map in it, at any depth, has its keys in order, none twice.
theorem acceptItem_canonical {b : Bytes} {i : ViewItem} (ha : acceptItem ser deser b = some i) :
    b = encodeItem ser i ∧ Canonical (.map i.output) = true := by
  -- Unfold the receiver's steps.
  unfold acceptItem at ha
  -- See what the bytes decoded to.
  cases hd : decodeItem deser b with
  -- Not decodable: nothing was accepted.
  | none => simp [hd] at ha
  -- Decoded to some item `j`.
  | some j =>
    -- Look at the re-encode check.
    simp only [hd] at ha
    -- Passed or failed.
    by_cases hc : encodeItem ser j = b
    -- Passed: the accepted item is `j`, and the bytes its encoding.
    · rw [if_pos hc] at ha
      -- So `j` is `i`.
      have hj : j = i := Option.some.inj ha
      -- Speak of `j`.
      rw [← hj]
      refine ⟨hc.symm, ?_⟩
      -- The bytes read back as a value with no map key twice, and `j` was read from it, so
      -- `j` is written with none either.
      have hnd : NoDupKeys j.toCbor = true := by
        cases hv : deser b with
        | none => simp [decodeItem, hv] at hd
        | some v =>
          simp only [decodeItem, hv, Option.some_bind] at hd
          exact ViewItem.ofCbor_noDup (hdup b v hv) hd
      -- The writer wrote these bytes, so they are some canonical value's.
      obtain ⟨w, hw, he⟩ := hsort j.toCbor hnd
      -- They read back as that value, so it is what `j` was read from.
      have hb : deser b = some w := by rw [← hc, encodeItem, ← he]; exact hser w hw
      simp only [decodeItem, hb, Option.some_bind] at hd
      exact ViewItem.ofCbor_canonical hw hd
    -- Failed: nothing was accepted.
    · rw [if_neg hc] at ha
      -- Contradiction.
      simp at ha

include hser hsort hdup in
-- Bytes that a lenient reader takes as a value with some map out of order, or a key twice, are
-- refused: whether it is the item's own fields or a map anywhere inside its output.
theorem acceptItem_rejects_reordered (rev : Bytes) (v : Cbor) (hrev : deser rev = some v)
    (hv : Canonical v = false) : acceptItem ser deser rev = none := by
  -- Suppose some item were accepted.
  cases ha : acceptItem ser deser rev with
  | none => rfl
  | some i =>
    -- The bytes would be the writer's, with a canonical output.
    have h := acceptItem_canonical ser deser hser hsort hdup ha
    -- So they read back as that canonical value.
    have hb := hser _ (ViewItem.toCbor_canonical i h.2)
    rw [show ser i.toCbor = rev from h.1.symm, hrev] at hb
    -- But they read back as one that is not.
    rw [Option.some.inj hb, ViewItem.toCbor_canonical i h.2] at hv
    simp at hv

include hser hsort hdup in
-- The receiver refuses bytes that are no writer's bytes of any item with a canonical output:
-- it accepts only bytes the writer would write.
theorem acceptItem_rejects_unwritten (b : Bytes)
    (hb : ∀ i : ViewItem, Canonical (.map i.output) = true → encodeItem ser i ≠ b) :
    acceptItem ser deser b = none := by
  -- Suppose some item were accepted.
  cases ha : acceptItem ser deser b with
  -- None was: refused.
  | none => rfl
  -- Item `i` was.
  | some i =>
    -- Then the bytes would be the writer's bytes of it, with a canonical output.
    have h := acceptItem_canonical ser deser hser hsort hdup ha
    -- Which they are not.
    exact absurd h.1.symm (hb i h.2)

include hser hsort hdup in
-- The receiver refuses bytes holding `-0.0`, such as a float written `0xfb 0x80 0x00 …`
-- (`floatBits_neg_zero`), whatever its lenient reader `deser` makes of them: reading them
-- as written (`deserRaw`, which keeps `-0.0`), they hold a `-0.0`, and the writer's bytes of an
-- item read that way hold none, because the writer writes only a block's floats, never `-0.0`
-- (`hasNegZero_embed`). So the re-encode of whatever `deser` gave back differs from them.
-- `hraw` says the bytes the writer writes of a canonical value read back, as written, as that
-- value: the same contract as `hser`, one level down, where a float is its bits.
theorem acceptItem_rejects_neg_zero (deserRaw : Bytes → Option RawCbor)
    (hraw : ∀ v, Canonical v = true → deserRaw (ser v) = some (embed v))
    {b : Bytes} {r : RawCbor} (hb : deserRaw b = some r) (hz : hasNegZero r = true) :
    acceptItem ser deser b = none := by
  -- Suppose some item were accepted.
  cases ha : acceptItem ser deser b with
  -- None was: refused.
  | none => rfl
  -- Item `i` was.
  | some i =>
    -- Then the bytes are the writer's bytes of it, with a canonical output.
    have h := acceptItem_canonical ser deser hser hsort hdup ha
    -- Read as written, the writer's bytes are the item's value, as raw.
    have hr := hraw _ (ViewItem.toCbor_canonical i h.2)
    -- And those are the bytes received, which read as `r`.
    rw [encodeItem] at h
    rw [← h.1, hb] at hr
    -- So `r` is the item's value as raw, which holds no `-0.0`.
    rw [Option.some.inj hr, hasNegZero_embed] at hz
    -- But `r` holds one.
    exact absurd hz (by decide)

-- RED (maps written as given): a writer that does not sort the maps inside an output writes a
-- peer's reordered output document back as it came. The re-encode check then passes, and one
-- document has two accepted byte forms. `hsort` is what rules such a writer out.
theorem red_unsorted_output_taken (i : ViewItem) (rev : Bytes)
    (hrev : deser rev = some i.toCbor) (hasis : ser i.toCbor = rev) :
    acceptItem ser deser rev = some i := by
  -- The bytes decode to the item, and it is written back as the same bytes.
  simp [acceptItem, decodeItem, encodeItem, hrev, hasis, ViewItem.ofCbor_toCbor]

include hser in
-- Different view items are different bytes: a view item's CID covers its group, index,
-- output and view definition.
theorem encodeItem_inj {a b : ViewItem} (ha : Canonical (.map a.output) = true)
    (hb : Canonical (.map b.output) = true) (e : encodeItem ser a = encodeItem ser b) : a = b :=
  -- Same bytes, same CBOR, same item.
  ViewItem.toCbor_inj (ser_inj ser deser hser (ViewItem.toCbor_canonical a ha)
    (ViewItem.toCbor_canonical b hb) e)

end

-- An item whose output is `{"score": x}`, as raw: the view item's map with any finite float.
def rawScoreItem (group view : CidV1) (index : U64) (x : FiniteBits) : RawCbor :=
  -- View, group, index, then the output map with one float.
  .map [(kView, .cid view), (kGroup, .cid group), (kIndex, .uint index),
    (kOutput, .map [(⟨[115, 99, 111, 114, 101], by decide⟩, .float x)])]

-- RED (`-0.0` kept): a writer that wrote a float's bits as given (`serRaw`, whose bytes its
-- reader `deserRaw` reads back as written, `h0` and `h1`) writes the outputs `{"score": 0.0}`
-- and `{"score": -0.0}`, which are the same number, as two different byte forms, and so under
-- two CIDs unless those two rows are a SHA-256 collision; and the strict decoder refuses the
-- second form's float. `writeFloat` is what rules this writer out: it writes `-0.0` as `0.0`.
theorem red_neg_zero_two_forms {Digest : Type} (serRaw : RawCbor → Bytes)
    (deserRaw : Bytes → Option RawCbor) (sha : Bytes → Digest) (group view : CidV1) (index : U64)
    (h0 : deserRaw (serRaw (rawScoreItem group view index posZeroBits)) =
      some (rawScoreItem group view index posZeroBits))
    (h1 : deserRaw (serRaw (rawScoreItem group view index negZero)) =
      some (rawScoreItem group view index negZero))
    (hsha : ¬ Collide sha (serRaw (rawScoreItem group view index posZeroBits))
      (serRaw (rawScoreItem group view index negZero))) :
    sameNumber posZeroBits negZero ∧
      serRaw (rawScoreItem group view index posZeroBits) ≠
        serRaw (rawScoreItem group view index negZero) ∧
      sha (serRaw (rawScoreItem group view index posZeroBits)) ≠
        sha (serRaw (rawScoreItem group view index negZero)) ∧
      strictFloat negZero = none := by
  -- The two byte forms differ: equal bytes would read back as one value.
  have hne : serRaw (rawScoreItem group view index posZeroBits) ≠
      serRaw (rawScoreItem group view index negZero) := by
    -- Suppose they were equal.
    intro e
    -- Then the two values read back from them are equal.
    rw [e, h1] at h0
    -- So the two floats are, and their bits are 2^63 and 0.
    have hv := congrArg (fun r => match r with
      | .map [_, _, _, (_, .map [(_, .float x)])] => x.val.val
      | _ => 0) (Option.some.inj h0)
    -- Which differ.
    exact absurd hv (by simp [rawScoreItem, negZero, posZeroBits, negZeroBits] <;> decide)
  -- Both are zeros; their bytes differ; so do their hashes, unless they collide; and the
  -- strict decoder refuses `-0.0`.
  exact ⟨Or.inr ⟨by decide, by decide⟩, hne, fun e => hne (eq_of_not_collide hsha e),
    strictFloat_neg_zero⟩

end ViewBlockEncoding
