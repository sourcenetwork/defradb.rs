/-!
# PieceList — a value's pieces, the flat list that commits to them, the cut the
# list was made with, and where each byte falls

The story. A value is cut where its own bytes say. Each piece is addressed by the
BLAKE3 hash of its own bytes, and a node ships one flat list: a DAG-CBOR map that
holds the cut spec — the cutter's name, its version, its normalization level, its
three sizes and its gear table — the piece hash and the piece codec, and then the
entries, a hash and a length per piece. The BLAKE3 hash of exactly those bytes is
the list's root. Two nodes that agree on a root agree on every piece and on the
cut they were made with, so each reads only the pieces it lacks, verifies each
against the hash the list states, and can cut the value again exactly as it was
cut.

Who acts: the writer, which cuts the value and writes the list; the reader, which
reads a list and then asks for pieces by offset or by range.

What must never happen:

* a list that reads back as other pieces than it was written from, so two nodes
  disagree on a value they both hold;
* a list that keeps its pieces but not the cut it was made with, so a reader
  re-cuts other pieces than the writer cut;
* a byte of the value in no piece, or in two pieces, so a read misses it or is
  answered with a piece that does not hold it;
* a range answered with pieces outside the bytes it asks for, so a reader pays
  for pieces it did not need or trusts one it should have skipped;
* two different lists sharing a root, so agreeing on the root means nothing.

Rust anchors: `crates/foundation/pieces/src/list.rs` `PieceList::encode`,
`PieceList::decode`, `PieceList::root`, `Entry::new`, `VERSION`;
`crates/foundation/pieces/src/cutter/spec.rs` `CutSpec`, `CutSpec::cutter`;
`crates/foundation/pieces/src/offset.rs` `Offsets::locate`, `Offsets::range`;
`crates/foundation/pieces/src/value_id.rs` `ValueId::of`.

The root names a cut; a value's id names the bytes. `PieceWriter` hashes every
byte it is fed, so the id is the digest of the whole value and its length, and
`valueId_cut_independent` is why two cuts of one value share it.

What it trusts:

* BLAKE3 does not collide. Stated as the digest being injective, which
  `root_commits` takes as a hypothesis and `neg_constant_digest_collides` shows
  is load-bearing: a digest that identifies fewer inputs commits to nothing.
* The list's lengths stay inside the crate's bounds, which `Valid` states and
  the ceiling ties to the thirty-two bits a length is written in
  (`valid_lengths_fit_the_wire`).

Correspondence note: the model's decoder refuses the entries the crate's decoder
refuses — a piece of no bytes and one past the ceiling (`Valid`, which
`decode_refuses_empty_entry` and `decode_refuses_over_ceiling` pin, against
`crates/foundation/pieces/src/list.rs` `Entry::new`). The count and the lengths
are naturals on both sides, and a nonminimal integer for either is refused in
section 8 (`decodeBytes_canonical`) as the crate's re-encode check refuses it.

Correspondence note: sections 1 to 7 model the fields a list holds. Section 8
models the bytes themselves: `crates/foundation/pieces/src/list.rs`
`PieceList::encode` and `PieceList::decode` write and read the DAG-CBOR map — its
one-letter keys in canonical order, each integer in the fewest bytes it takes,
the two-byte header in front of each thirty-two-byte hash, and the texts. There
`encodeBytes` and `decodeBytes` are the crate's two functions, and
`decodeBytes_encodeBytes` is the round-trip the crate's own test holds it to.
`decodeBytes` re-writes what it read and refuses bytes that differ, which is the
crate's `Error::NotCanonical` check, and `decodeBytes_canonical` is why a list has
one byte string and so one root. `entryWire_sizes` is the arithmetic the entry
sizes come from, and `empty_list_length` and `one_piece_list_length` pin the
two lengths `crates/foundation/pieces/tests/list.rs` asserts.

Correspondence note: `locateFrom` is the arithmetic answer, written as a walk so
it can be proved about; `Offsets::locate` is the binary search for that same
answer over the same cumulative ends, and
`crates/foundation/pieces/tests/offset.rs a_lookup_over_a_cut_value_adds_up_the_pieces_before_it`
walks every byte of a cut value and holds the binary search to
`locate_absolute` there — the pieces before the one it answers with, plus the
offset inside it, are the byte it was asked about.

Correspondence note: the texts section 8 writes are the bytes Rust writes for them
as long as they are ASCII (`chars_utf8Bytes`, `ascii_length_utf8ByteSize`):
Rust's DAG-CBOR counts and writes a text's UTF-8 bytes, which are a character's
own number under 128 and several bytes above it. Section 8 states a name as its
characters, one number each, reads a text only while its bytes are ASCII
(`textRead`, and `textRead_refuses_nonAscii` is what it refuses without that
check), and every round trip it proves takes the names to be ASCII, which
`WellFormed.cutterAscii` and `WellFormed.gearAscii` carry. Sections 1 to 7 count
a name's characters and the way back, for any string, so they are the model's own
counts and not a claim about Rust's bytes. A list naming a cutter or gear table
outside ASCII is read by the crate as UTF-8 and refused by the model
(`decodeBytes_refuses_nonAscii`), so the model states less than the crate reads
and never more.

Correspondence note: `Region`'s first two fields are the crate's `Region::from`
and `Region::to`. `from` is a keyword here, so they are `first` and `last`, in
the same order and with the same meaning.
-/

namespace PieceList

/-! ## 1. The fields a list holds -/

/-- A string's characters as the model counts them, one number per character.
    Rust's DAG-CBOR counts text in UTF-8 bytes, which agree with these exactly
    for ASCII names (`chars_utf8Bytes`), and a list naming a non-ASCII cutter is
    outside what the model states. -/
def chars (s : String) : List Nat := s.toList.map Char.toNat

/-- A name holds only ASCII characters: the model's characters are then the
    bytes Rust writes, and its count their count. -/
def ascii (s : String) : Prop := ∀ c ∈ s.data, c.toNat < 128

instance (s : String) : Decidable (ascii s) := by
  unfold ascii
  infer_instance

/-- The bytes Rust writes for a string: DAG-CBOR texts are UTF-8. -/
def utf8Bytes (s : String) : List Nat := (s.toUTF8.data.toList).map UInt8.toNat

/-- An ASCII character encodes as the one byte its number is. -/
theorem utf8EncodeChar_ascii (c : Char) (h : c.toNat < 128) :
    (String.utf8EncodeChar c).map UInt8.toNat = [c.toNat] := by
  have hv : c.val.toNat = c.toNat := rfl
  have hle : c.val ≤ 0x7f := by show c.val.toNat ≤ 127; omega
  simp [String.utf8EncodeChar, hle, UInt32.toNat_toUInt8, hv,
    Nat.mod_eq_of_lt (by omega : c.toNat < 256)]

/-- An ASCII name's numbers are the bytes UTF-8 writes for it. -/
theorem chars_utf8Bytes (s : String) (h : ascii s) : chars s = utf8Bytes s := by
  have hchar : ∀ (ds : List Char), (∀ c ∈ ds, c.toNat < 128) →
      ds.map Char.toNat = (ds.flatMap String.utf8EncodeChar).map UInt8.toNat := by
    intro ds
    induction ds with
    | nil => simp
    | cons c t ih =>
      intro hds
      have hc : c.toNat < 128 := hds c (by simp)
      simp only [List.flatMap_cons, List.map_append, List.map_map, Function.comp,
        utf8EncodeChar_ascii c hc, List.map_cons, List.map_nil, List.append_nil]
      rw [← ih (fun x hx => hds x (by simp [hx]))]
      rfl
  unfold chars utf8Bytes
  simp only [String.toList, String.toUTF8, ByteArray.data, ByteArray.mk, Array.toList]
  exact hchar s.data h

/-- An ASCII name's characters are as many as the bytes Rust writes for it. -/
theorem ascii_length_utf8ByteSize (s : String) (h : ascii s) :
    (chars s).length = s.utf8ByteSize := by
  rw [chars_utf8Bytes s h, ← String.size_toUTF8]
  simp only [utf8Bytes, String.toUTF8, ByteArray.size, ByteArray.data, ByteArray.mk,
    List.length_map, Array.toList]

/-- A string as a list writes it: how many characters it has, then each of them.
    The count first is what keeps `fastcdc` from being read into the field after
    it. -/
def strBytes (s : String) : List Nat := (chars s).length :: chars s

/-- An integer as the model writes it: the number itself, one element of the
    byte list. The bytes a number takes on the wire are section 8's business
    (`natWire`); here the model counts what they state. -/
def natBytes (n : Nat) : List Nat := [n]

/-- Read an integer off the front, with the bytes left over. -/
def readNat : List Nat → Option (Nat × List Nat)
  | [] => none
  | n :: rest => some (n, rest)

/-- Read a string off the front: its count, then that many characters, so the
    characters of one name are never read as the next field's. -/
def readString : List Nat → Option (String × List Nat)
  | [] => none
  | n :: rest =>
    if n ≤ rest.length then
      some (String.mk ((rest.take n).map Char.ofNat), rest.drop n)
    else none

/-- The cut a list was made with: which cutter, at which version, at which
    normalization level, over which gear table, and at which sizes. Every field
    is here because a reader that has only the list must cut exactly the way the
    writer cut, and nothing in code may decide it instead. -/
structure CutSpec where
  cutter : String
  version : Nat
  normalization : Nat
  sizes : Nat × Nat × Nat
  gear : String
  deriving DecidableEq, Repr

/-- The integers a spec states: the cutter's version, the normalization level,
    and the minimum, average and maximum size in bytes. Read as one run, they are
    the whole of what a re-cut runs. -/
def readSizes : List Nat → Option (Nat × Nat × Nat × Nat × Nat × List Nat)
  | version :: normalization :: lo :: av :: hi :: rest => some (version, normalization, lo, av, hi, rest)
  | _ => none

/-- A cut spec as a list writes it: the cutter's name, the numbers it ran at, and
    the gear table's name. -/
def specBytes (s : CutSpec) : List Nat :=
  strBytes s.cutter ++ natBytes s.version ++ natBytes s.normalization ++
    natBytes s.sizes.1 ++ natBytes s.sizes.2.1 ++ natBytes s.sizes.2.2 ++
      strBytes s.gear

/-- Read a cut spec off the front: the cutter's name, the five numbers it ran at,
    and the gear table's name. -/
def readSpec (bs : List Nat) : Option (CutSpec × List Nat) :=
  match readString bs with
  | none => none
  | some (cutter, rest) =>
    match readSizes rest with
    | none => none
    | some (version, normalization, lo, av, hi, rest') =>
      match readString rest' with
      | none => none
      | some (gear, rest'') =>
        some (⟨cutter, version, normalization, (lo, av, hi), gear⟩, rest'')

/-- An integer written by `natBytes` reads back as that integer. -/
theorem readNat_bytes (n : Nat) (rest : List Nat) :
    readNat (natBytes n ++ rest) = some (n, rest) := by
  simp [natBytes, readNat]

/-- A string written by `strBytes` reads back as that string and leaves what
    follows it: the count keeps one name's characters off the next field. -/
theorem readString_bytes (s : String) (rest : List Nat) :
    readString (strBytes s ++ rest) = some (s, rest) := by
  have hmap : (chars s).map Char.ofNat = s.toList := by
    simp only [chars]
    rw [List.map_map]
    exact List.map_id'' Char.ofNat_toNat s.toList
  have hmk : String.mk s.toList = s := by cases s; rfl
  simp only [readString, strBytes, List.length_cons, List.append_assoc,
    List.cons_append, List.nil_append, List.take_left, List.drop_left]
  rw [hmap]
  simp [hmk]

/-- A cut spec written by `specBytes` reads back as that spec, field for field: a
    reader re-cuts with exactly the cutter, version, normalization level, sizes
    and gear table its writer cut with. -/
theorem readSpec_bytes : ∀ (s : CutSpec) (rest : List Nat),
    readSpec (specBytes s ++ rest) = some (s, rest)
  | ⟨cutter, version, normalization, (lo, av, hi), gear⟩, rest => by
    simp [specBytes, natBytes, readSpec, readSizes, readString_bytes]

/-! ## 2. The list's bytes -/

/-- The bytes of a piece's hash: BLAKE3 is 32 of them. -/
def HASH_BYTES : Nat := 32

/-- The layout version every list states. A list's bytes are part of the wire
    format, so a change to them is a new version, never an edit. -/
def LIST_VERSION : Nat := 1

/-- The largest piece a list may hold: the cutter's ceiling of 4 MiB. -/
def CEILING : Nat := 4 * 1024 * 1024

/-- One piece as a list holds it: the hash of its bytes and how many there are.
    The hash is kept as its bytes so that two lists' bytes can be compared the
    way a root compares them. -/
structure Entry where
  hash : List Nat
  len : Nat
  deriving DecidableEq, Repr

/-- A list as it is written and read: the cut it was made with and its pieces, in
    the order the cutter emitted them. -/
structure PieceListWire where
  spec : CutSpec
  entries : List Entry
  deriving DecidableEq, Repr

/-- A piece's own bytes in the list: its hash, then its length. -/
def wire (e : Entry) : List Nat := e.hash ++ natBytes e.len

/-- The list's bytes: the layout version, how many pieces there are, the cut the
    pieces were cut with, then a hash and a length per piece. This is what the
    root hashes, so it is the whole of the commitment — the spec is inside it,
    which is why two cuts of one value have two roots. -/
def encode (l : PieceListWire) : List Nat :=
  LIST_VERSION ::
    (natBytes l.entries.length ++ (specBytes l.spec ++ l.entries.flatMap wire))

/-- The first `n` bytes and the rest, or nothing when there are not `n` of them. -/
def takeExactly (n : Nat) (bs : List Nat) : Option (List Nat × List Nat) :=
  if n ≤ bs.length then some (bs.take n, bs.drop n) else none

/-- Taking a list's own length off the front of it leaves exactly its rest. -/
theorem takeExactly_append (xs rest : List Nat) :
    takeExactly xs.length (xs ++ rest) = some (xs, rest) := by
  unfold takeExactly
  have hle : xs.length ≤ (xs ++ rest).length := by simp
  rw [if_pos hle, List.take_left, List.drop_left]

/-- Read one piece: a hash of the fixed width, then a length. -/
def readEntry (bs : List Nat) : Option (Entry × List Nat) :=
  match takeExactly HASH_BYTES bs with
  | none => none
  | some (hash, rest) =>
    match readNat rest with
    | none => none
    | some (len, rest') => some (⟨hash, len⟩, rest')

/-- Read `n` pieces off the front. -/
def readEntries : Nat → List Nat → Option (List Entry × List Nat)
  | 0, bs => some ([], bs)
  | Nat.succ n, bs =>
    match readEntry bs with
    | none => none
    | some (e, rest) =>
      match readEntries n rest with
      | none => none
      | some (es, rest') => some (e :: es, rest')

/-- Whether one piece holds a length a piece may hold: at least one byte, and no
    more than the cutter's ceiling. -/
def validLen (e : Entry) : Bool := decide (1 ≤ e.len) && decide (e.len ≤ CEILING)

/-- Whether every piece of a list holds a length a piece may hold, which is what
    the crate's `Entry::new` checks and `PieceList::decode` therefore never
    reads past. -/
def valid (es : List Entry) : Bool := es.all validLen

/-- A well-formed list: every piece holds at least one byte, and no more than the
    cutter's ceiling. An entry of no bytes is not a piece, and one above the
    ceiling is not what a cutter cuts. -/
def Valid (es : List Entry) : Prop := ∀ e ∈ es, 1 ≤ e.len ∧ e.len ≤ CEILING

/-- The list a reader may read, as a proposition: the check the decoder runs is
    exactly the rule a list's lengths must hold. -/
theorem valid_iff (es : List Entry) : valid es = true ↔ Valid es := by
  unfold valid Valid validLen
  rw [List.all_eq_true]
  constructor
  · intro h e he
    have := h e he
    simp at this
    omega
  · intro h e he
    have := h e he
    simp [this]


/-- Everything after the layout version: how many pieces there are, the cut they
    were cut with, then the pieces. The crate's `PieceList::decode` inlines this
    and refuses bytes that are not the canonical encoding of the list they read
    as, which is where bytes past the last piece are refused; here such bytes are
    simply refused (`decode_trailing`). -/
def decodeAfter (rest : List Nat) : Option PieceListWire :=
  match readNat rest with
  | none => none
  | some (count, rest') =>
    match readSpec rest' with
    | none => none
    | some (spec, rest'') =>
      match readEntries count rest'' with
      | none => none
      -- A piece of no bytes, or one past the ceiling, is not a piece a cutter
      -- cuts, so a list holding one is refused rather than read.
      | some (es, []) => if valid es then some ⟨spec, es⟩ else none
      | some (_, _ :: _) => none

/-- Read a list from its bytes, refusing another layout version: a change to the
    bytes is a new version, so an old reader never guesses at a new list. -/
def decode (bs : List Nat) : Option PieceListWire :=
  match bs with
  | [] => none
  | v :: rest => if v = LIST_VERSION then decodeAfter rest else none

/-- A piece whose hash is the width the list states reads back with its length
    and leaves the following pieces' bytes untouched. -/
theorem readEntry_wire (e : Entry) (hwidth : e.hash.length = HASH_BYTES)
    (rest : List Nat) : readEntry (wire e ++ rest) = some (e, rest) := by
  unfold wire readEntry
  rw [← hwidth, List.append_assoc, takeExactly_append]
  simp only [readNat_bytes]

/-- Reading back the pieces a list wrote gives those pieces, in order, and leaves
    whatever follows them. -/
theorem readEntries_encode : ∀ (es : List Entry),
    (∀ e ∈ es, e.hash.length = HASH_BYTES) → ∀ rest : List Nat,
    readEntries es.length (es.flatMap wire ++ rest) = some (es, rest) := by
  intro es
  induction es with
  | nil => intro _ rest; simp [readEntries]
  | cons e es ih =>
    intro hwidth rest
    have hw : e.hash.length = HASH_BYTES := hwidth e (by simp)
    have htail : ∀ x ∈ es, x.hash.length = HASH_BYTES := fun x hx => hwidth x (by simp [hx])
    have hgoal := ih htail rest
    simp only [List.length_cons, List.flatMap_cons, List.append_assoc]
    show readEntries (Nat.succ es.length) (wire e ++ (es.flatMap wire ++ rest))
      = some (e :: es, rest)
    simp only [readEntries, readEntry_wire e hw, hgoal]

/-- A list reads back as the list it was written from: the pieces and the cut they
    were cut with both survive, so two nodes that exchange a list exchange the
    same cut of the same pieces, and a reader re-cuts what the writer cut. -/
theorem decode_encode (l : PieceListWire)
    (hwidth : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES) (hvalid : Valid l.entries) :
    decode (encode l) = some l := by
  obtain ⟨spec, es⟩ := l
  show (if LIST_VERSION = LIST_VERSION then
    decodeAfter (natBytes es.length ++ (specBytes spec ++ es.flatMap wire))
      else none) = some ⟨spec, es⟩
  rw [if_pos rfl]
  unfold decodeAfter
  rw [readNat_bytes]
  dsimp only
  rw [readSpec_bytes]
  dsimp only
  rw [← List.append_nil (es.flatMap wire), readEntries_encode es hwidth ([] : List Nat)]
  dsimp only
  rw [if_pos ((valid_iff es).mpr hvalid)]

/-- Two lists with the same bytes hold the same cut and the same pieces: one root
    names one cut of one value, so the root is not committing to two things at
    once. This is what replaces "a version byte names the layout": the bytes now
    name the cut as well. -/
theorem encode_injective (l l' : PieceListWire)
    (hwidth : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES)
    (hvalid : Valid l.entries)
    (hwidth' : ∀ e ∈ l'.entries, e.hash.length = HASH_BYTES)
    (hvalid' : Valid l'.entries)
    (h : encode l = encode l') : l = l' := by
  have hdecode : decode (encode l) = decode (encode l') := by rw [h]
  rw [decode_encode l hwidth hvalid, decode_encode l' hwidth' hvalid'] at hdecode
  exact Option.some.inj hdecode

/-- A list says which cut it was made with: reading a list back gives the spec its
    writer cut with, so a re-cut runs the same cutter, version, normalization
    level, sizes and gear table the list states. -/
theorem spec_survives_decode (l : PieceListWire)
    (hwidth : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES) (hvalid : Valid l.entries) :
    (decode (encode l)).map PieceListWire.spec = some l.spec := by
  rw [decode_encode l hwidth hvalid]
  rfl

/-- Bytes past a list's last piece are refused, not read as another piece: a
    reader can tell a whole list from one with something appended. -/
theorem decode_trailing (l : PieceListWire)
    (hwidth : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES) (b : Nat) :
    decode (encode l ++ [b]) = none := by
  obtain ⟨spec, es⟩ := l
  show (if LIST_VERSION = LIST_VERSION then
    decodeAfter ((natBytes es.length ++ (specBytes spec ++ es.flatMap wire)) ++ [b])
      else none) = none
  rw [if_pos rfl]
  unfold decodeAfter
  rw [List.append_assoc, readNat_bytes]
  dsimp only
  rw [List.append_assoc, readSpec_bytes]
  dsimp only
  rw [readEntries_encode es hwidth [b]]

/-- The pieces of a list, read off the bytes a list writes: the walk the decoder
    takes past the count and the spec. -/
theorem readEntries_encode_nil (es : List Entry)
    (hwidth : ∀ e ∈ es, e.hash.length = HASH_BYTES) :
    readEntries es.length (es.flatMap wire) = some (es, []) := by
  have := readEntries_encode es hwidth ([] : List Nat)
  simpa using this

/-- A list holding a piece of no bytes is refused, not read as an empty piece: a
    piece of a value holds bytes, so this is the rule the crate's `Entry::new`
    enforces and this is the model holding to it. -/
theorem decode_refuses_empty_entry (spec : CutSpec) (es : List Entry) (e : Entry)
    (he : e ∈ es) (hlen : e.len = 0)
    (hwidth : ∀ e ∈ es, e.hash.length = HASH_BYTES) :
    decode (encode ⟨spec, es⟩) = none := by
  have hnot : valid es = false := by
    cases hv : valid es with
    | false => rfl
    | true =>
      have := ((valid_iff es).mp hv) e he
      omega
  show (if LIST_VERSION = LIST_VERSION then
    decodeAfter (natBytes es.length ++ (specBytes spec ++ es.flatMap wire)) else none) = none
  rw [if_pos rfl]
  unfold decodeAfter
  rw [readNat_bytes]
  dsimp only
  rw [readSpec_bytes]
  dsimp only
  rw [readEntries_encode_nil es hwidth]
  dsimp only
  rw [hnot]
  rfl

/-- RED for the refusal above: the same entry bytes do read as a piece of no
    bytes, so without the validity check the decoder would read one. -/
theorem neg_decode_reads_empty_entry (hash rest : List Nat)
    (hwidth : hash.length = HASH_BYTES) :
    readEntry (hash ++ (0 :: rest)) = some (⟨hash, 0⟩, rest) := by
  unfold readEntry
  rw [← hwidth, takeExactly_append]
  simp [natBytes, readNat]

/-- A list holding a piece longer than the cutter's ceiling is refused too: no
    piece a list may name is past the four mebibytes a piece reaches. -/
theorem decode_refuses_over_ceiling (spec : CutSpec) (es : List Entry) (e : Entry)
    (he : e ∈ es) (hlen : CEILING < e.len)
    (hwidth : ∀ e ∈ es, e.hash.length = HASH_BYTES) :
    decode (encode ⟨spec, es⟩) = none := by
  have hnot : valid es = false := by
    cases hv : valid es with
    | false => rfl
    | true =>
      have := ((valid_iff es).mp hv) e he
      omega
  show (if LIST_VERSION = LIST_VERSION then
    decodeAfter (natBytes es.length ++ (specBytes spec ++ es.flatMap wire)) else none) = none
  rw [if_pos rfl]
  unfold decodeAfter
  rw [readNat_bytes]
  dsimp only
  rw [readSpec_bytes]
  dsimp only
  rw [readEntries_encode_nil es hwidth]
  dsimp only
  rw [hnot]
  rfl

/-! ## 3. Where each piece sits -/

/-- The lengths of a list's pieces: the layout the offsets walk. -/
def lens (es : List Entry) : List Nat := es.map Entry.len

/-- How many bytes a list's pieces hold together: the value's length. -/
def total (es : List Entry) : Nat := (lens es).sum

/-- The piece holding byte `o`, searching from the pieces laid out at `start`:
    how many pieces it comes after, and how far into that piece the byte is.
    The index is relative, so the walk folds one in per piece it steps over. -/
def locateFrom (o : Nat) (start : Nat) : List Nat → Option (Nat × Nat)
  | [] => none
  | len :: ls =>
    if o < start + len then some (0, o - start)
    else (locateFrom o (start + len) ls).map fun (i, inside) => (i + 1, inside)

/-- The piece holding byte `o` of a value, and where inside that piece the byte
    is. -/
def locate (es : List Entry) (o : Nat) : Option (Nat × Nat) := locateFrom o 0 (lens es)

/-- A byte the walk steps over is in one of the pieces before it: the walk only
    moves on when the byte is past the piece it is looking at. -/
theorem locateFrom_cover : ∀ (ls : List Nat) (o start : Nat),
    start ≤ o → o < start + ls.sum →
    ∃ i inside, ∃ len, locateFrom o start ls = some (i, inside) ∧
      ls[i]? = some len ∧ inside < len := by
  intro ls
  induction ls with
  | nil => intro o start hge hlt; simp at hlt; omega
  | cons len ls ih =>
    intro o start hge hlt
    unfold locateFrom
    split
    · -- the byte is inside this piece: the first one the walk looks at
      refine ⟨0, o - start, len, by simp, by simp, by omega⟩
    · -- it is past this piece, so it is in the pieces after it
      have hnext : start + len ≤ o := by omega
      have hsum : o < (start + len) + ls.sum := by
        simp only [List.sum_cons] at hlt
        omega
      obtain ⟨i, inside, len', hloc, hget, hin⟩ := ih o (start + len) hnext hsum
      refine ⟨i + 1, inside, len', ?_, ?_, hin⟩
      · rw [hloc]
        rfl
      · simpa using hget

/-- The walk finds a piece only for a byte the value holds: nothing past the end
    is ever answered with a piece. -/
theorem locateFrom_bound : ∀ (ls : List Nat) (o start i inside : Nat),
    locateFrom o start ls = some (i, inside) → o < start + ls.sum := by
  intro ls
  induction ls with
  | nil => intro o start i inside h; simp [locateFrom] at h
  | cons len ls ih =>
    intro o start i inside h
    unfold locateFrom at h
    split at h
    · -- the byte is inside this piece
      simp only [List.sum_cons]
      omega
    · -- it is in the pieces after this one
      simp only [List.sum_cons]
      rw [Option.map_eq_some'] at h
      obtain ⟨⟨i', inside'⟩, hrec, _⟩ := h
      have := ih o (start + len) i' inside' hrec
      omega

/-- Every byte of a value is in exactly one piece, and only those bytes are: the
    reader's question always has one answer, and never an answer past the end. -/
theorem locate_iff (es : List Entry) (o : Nat) :
    (∃ i inside, locate es o = some (i, inside)) ↔ o < total es := by
  constructor
  · rintro ⟨i, inside, h⟩
    have := locateFrom_bound (lens es) o 0 i inside h
    simpa [total] using this
  · intro h
    obtain ⟨i, inside, len, hloc, -, hin⟩ :=
      locateFrom_cover (lens es) o 0 (by omega) (by simpa [total] using h)
    exact ⟨i, inside, hloc⟩

/-- A byte is answered with a piece that holds it: the offset inside the piece is
    shorter than the piece, so a reader never looks past a piece it fetched. -/
theorem locate_inside (es : List Entry) (o i inside : Nat)
    (h : locate es o = some (i, inside)) : ∃ len, (lens es)[i]? = some len ∧ inside < len := by
  obtain ⟨i', inside', len, hloc, hget, hin⟩ :=
    locateFrom_cover (lens es) o 0 (by omega) (by
      have := locateFrom_bound (lens es) o 0 i inside h
      simpa [total] using this)
  simp only [locate] at h
  rw [hloc] at h
  obtain ⟨rfl, rfl⟩ := Option.some.inj h
  exact ⟨len, hget, hin⟩

/-- The walk answers with the byte that was asked for: the pieces it steps over
    are added up and the offset inside the located piece finishes the sum, so a
    lookup cannot answer with an earlier piece — offsets 0 to 29 of `[10, 20]`
    do not all come back as `(0, 0)`. -/
theorem locateFrom_absolute : ∀ (ls : List Nat) (o start i inside : Nat),
    start ≤ o → locateFrom o start ls = some (i, inside) →
      start + (ls.take i).sum + inside = o := by
  intro ls
  induction ls with
  | nil => intro o start i inside _ h; simp [locateFrom] at h
  | cons len ls ih =>
    intro o start i inside hge h
    unfold locateFrom at h
    split at h
    · -- the byte is inside this piece, which the walk has not stepped over
      simp only [Option.some.injEq, Prod.mk.injEq] at h
      obtain ⟨rfl, rfl⟩ := h
      simp only [List.take_zero, List.sum_nil, Nat.add_zero]
      omega
    · -- the byte is past this piece, so the walk adds its length and steps on
      rw [Option.map_eq_some'] at h
      obtain ⟨⟨i', inside'⟩, hrec, heq⟩ := h
      simp only [Prod.mk.injEq] at heq
      obtain ⟨rfl, rfl⟩ := heq
      have hge' : start + len ≤ o := by omega
      have := ih o (start + len) i' inside' hge' hrec
      simp only [List.take_succ_cons, List.sum_cons]
      omega

/-- A byte's lookup is answered by the piece holding it: what the pieces before
    the located one hold, plus the offset inside it, is exactly the offset asked
    for. -/
theorem locate_absolute (es : List Entry) (o i inside : Nat)
    (h : locate es o = some (i, inside)) :
    ((lens es).take i).sum + inside = o := by
  have := locateFrom_absolute (lens es) o 0 i inside (by omega) h
  omega

/-- The walk steps forward as the byte does: a byte later in the value is in the
    same piece or a later one, never an earlier one. -/
theorem locateFrom_index_mono : ∀ (ls : List Nat) (start a b ia ib xa xb : Nat),
    locateFrom a start ls = some (ia, xa) → locateFrom b start ls = some (ib, xb) →
    a ≤ b → ia ≤ ib := by
  intro ls
  induction ls with
  | nil => intro start a b ia ib xa xb h; simp [locateFrom] at h
  | cons len ls ih =>
    intro start a b ia ib xa xb ha hb hab
    unfold locateFrom at ha hb
    by_cases hinside : b < start + len
    · -- the later byte is inside this piece, so it comes first
      rw [if_pos hinside] at hb
      rw [if_pos (by omega)] at ha
      simp only [Option.some.injEq, Prod.mk.injEq] at ha hb
      omega
    · rw [if_neg hinside] at hb
      by_cases hainside : a < start + len
      · -- the earlier byte is inside this piece: it is piece zero of the walk
        rw [if_pos hainside] at ha
        rw [Option.map_eq_some'] at hb
        obtain ⟨⟨ib', xb'⟩, -, heqb⟩ := hb
        simp only [Option.some.injEq, Prod.mk.injEq] at ha heqb
        omega
      · -- both are past this piece, so both answers come from further on
        rw [if_neg hainside] at ha
        rw [Option.map_eq_some'] at ha hb
        obtain ⟨⟨ia', xa'⟩, hra, heqa⟩ := ha
        obtain ⟨⟨ib', xb'⟩, hrb, heqb⟩ := hb
        simp only [Prod.mk.injEq] at heqa heqb
        have := ih (start + len) a b ia' ib' xa' xb' hra hrb hab
        omega

/-! ## 4. The ranges a read asks for -/

/-- The pieces a byte range of a value lies in, and how much of the first and
    last piece the range keeps. `keep` is how far into the last piece the range
    reaches; on a one-piece range the reader takes `skip` to `keep` of it. -/
structure Region where
  first : Nat
  last : Nat
  skip : Nat
  keep : Nat
  deriving DecidableEq, Repr

/-- The pieces covering `n` bytes from `o`: nothing for an empty range or one
    that starts at or past the end, and a range that runs past the end stops
    there. -/
def region (es : List Entry) (o n : Nat) : Option Region :=
  if n = 0 then none
  else if total es ≤ o then none
  else
    match locate es o with
    | none => none
    | some p =>
      match locate es ((total es).min (o + n) - 1) with
      | none => none
      | some q => some ⟨p.1, q.1, p.2, q.2 + 1⟩

/-- The upper end of a range stops at the value's end. -/
theorem region_stop_le (es : List Entry) (o n : Nat) : (total es).min (o + n) ≤ total es :=
  Nat.min_le_left _ _

/-- A range covers no pieces exactly when it asks for no bytes or starts past the
    value: the reader is never told to fetch nothing for a range that has bytes
    in it. -/
theorem region_some_iff (es : List Entry) (o n : Nat) :
    (∃ r, region es o n = some r) ↔ n ≠ 0 ∧ o < total es := by
  constructor
  · rintro ⟨r, h⟩
    unfold region at h
    by_cases hn : n = 0
    · rw [if_pos hn] at h
      simp at h
    rw [if_neg hn] at h
    by_cases hpast : total es ≤ o
    · rw [if_pos hpast] at h
      simp at h
    exact ⟨hn, by omega⟩
  · rintro ⟨hn, ho⟩
    have hstop : (total es).min (o + n) - 1 < total es :=
      Nat.lt_of_le_of_lt (Nat.sub_le_sub_right (region_stop_le es o n) 1)
        (Nat.sub_one_lt (by omega))
    obtain ⟨first, skip, hfrom⟩ := (locate_iff es o).mpr ho
    obtain ⟨last, inside, hlast⟩ := (locate_iff es _).mpr hstop
    refine ⟨⟨first, last, skip, inside + 1⟩, ?_⟩
    unfold region
    rw [if_neg hn, if_neg (by omega : ¬ total es ≤ o), hfrom, hlast]

/-- A range that covers something names the pieces its two ends fall in, and says
    how much of each it keeps. -/
theorem region_decompose (es : List Entry) (o n : Nat) (r : Region)
    (h : region es o n = some r) :
    ∃ p q, locate es o = some p ∧ locate es ((total es).min (o + n) - 1) = some q ∧
      r = ⟨p.1, q.1, p.2, q.2 + 1⟩ := by
  unfold region at h
  by_cases hn : n = 0
  · rw [if_pos hn] at h
    simp at h
  rw [if_neg hn] at h
  by_cases hpast : total es ≤ o
  · rw [if_pos hpast] at h
    simp at h
  rw [if_neg hpast] at h
  cases hp : locate es o with
  | none => rw [hp] at h; simp at h
  | some p =>
    cases hq : locate es ((total es).min (o + n) - 1) with
    | none => rw [hp, hq] at h; simp at h
    | some q =>
      rw [hp, hq] at h
      simp only [Option.some.injEq] at h
      exact ⟨p, q, rfl, rfl, h.symm⟩

/-- A range's last piece is the first piece or a later one: the range never ends
    before it starts. -/
theorem region_first_le_last (es : List Entry) (o n : Nat) (r : Region)
    (h : region es o n = some r) : r.first ≤ r.last := by
  have hnb : n ≠ 0 := ((region_some_iff es o n).mp ⟨r, h⟩).1
  have ho : o < total es := ((region_some_iff es o n).mp ⟨r, h⟩).2
  have hn1 : 0 < n := Nat.pos_of_ne_zero hnb
  obtain ⟨p, q, hp, hq, rfl⟩ := region_decompose es o n r h
  have hle : o ≤ (total es).min (o + n) - 1 :=
    Nat.le_sub_one_of_lt (Nat.lt_of_succ_le (Nat.le_min.mpr ⟨ho, by omega⟩))
  exact locateFrom_index_mono (lens es) 0 o ((total es).min (o + n) - 1) p.1 q.1 p.2 q.2
    (by simpa [locate] using hp) (by simpa [locate] using hq) hle

/-- A range's first and last pieces hold the bytes it keeps: neither end reaches
    past the piece it names, so a reader fetches no piece it cannot use. -/
theorem region_inside (es : List Entry) (o n : Nat) (r : Region)
    (h : region es o n = some r) :
    (∃ len, (lens es)[r.first]? = some len ∧ r.skip < len) ∧
      ∃ len, (lens es)[r.last]? = some len ∧ r.keep ≤ len := by
  have ho : o < total es := ((region_some_iff es o n).mp ⟨r, h⟩).2
  obtain ⟨p, q, hp, hq, rfl⟩ := region_decompose es o n r h
  have hstop : (total es).min (o + n) - 1 < total es :=
    Nat.lt_of_le_of_lt (Nat.sub_le_sub_right (region_stop_le es o n) 1)
      (Nat.sub_one_lt (by omega))
  obtain ⟨len, hget, hin⟩ := locate_inside es o p.1 p.2 (by simpa [locate] using hp)
  obtain ⟨len', hget', hin'⟩ :=
    locate_inside es ((total es).min (o + n) - 1) q.1 q.2 (by simpa [locate] using hq)
  exact ⟨⟨len, hget, hin⟩, ⟨len', hget', by show q.2 + 1 ≤ len'; omega⟩⟩


/-! ## 5. The root -/

/-- The list's root: the digest of the list's bytes, and the only thing two nodes
    exchange to agree on what the value is made of and how it was cut. -/
def root (digest : List Nat → Nat) (l : PieceListWire) : Nat := digest (encode l)

/-- Given a digest that does not collide, one root names one list: two nodes
    holding the same root hold the same pieces under the same cut, which is the
    whole point of exchanging it. -/
theorem root_commits (digest : List Nat → Nat)
    (hinj : ∀ a b, digest a = digest b → a = b)
    (l l' : PieceListWire)
    (hwidth : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES)
    (hvalid : Valid l.entries)
    (hwidth' : ∀ e ∈ l'.entries, e.hash.length = HASH_BYTES)
    (hvalid' : Valid l'.entries)
    (h : root digest l = root digest l') : l = l' := by
  unfold root at h
  exact encode_injective l l' hwidth hvalid hwidth' hvalid' (hinj _ _ h)

/-- The same list always has the same root, so a writer that re-encodes a list it
    already holds does not change what other nodes see. -/
theorem root_same (digest : List Nat → Nat) (l l' : PieceListWire)
    (h : encode l = encode l') : root digest l = root digest l' := by
  unfold root
  rw [h]

/-- RED: a digest that names fewer inputs commits to nothing. Two different lists
    — an empty one and one holding a piece — share the root of a digest that
    answers the same for every input, so `root_commits` without its injectivity
    hypothesis would be false. -/
theorem neg_constant_digest_collides :
    ∃ l l' : PieceListWire, l ≠ l' ∧ root (fun _ => 0) l = root (fun _ => 0) l' := by
  refine ⟨⟨⟨"", 0, 0, (0, 0, 0), ""⟩, []⟩,
    ⟨⟨"", 0, 0, (0, 0, 0), ""⟩, [⟨List.replicate HASH_BYTES 0, 1⟩]⟩, ?_, rfl⟩
  simp

/-! ## 6. What a list may hold -/

/-- A valid list holds at least as many bytes as it has pieces: no piece of a
    value is empty, so the value is at least as long as its list. -/
theorem valid_total_ge_length (es : List Entry) (h : Valid es) : es.length ≤ total es := by
  induction es with
  | nil => simp [total, lens]
  | cons e es ih =>
    have hlen : 1 ≤ e.len := (h e (by simp)).1
    have htail : Valid es := fun x hx => h x (by simp [hx])
    have hrec := ih htail
    simp only [List.length_cons, total, lens, List.map_cons, List.sum_cons] at hrec ⊢
    omega

/-- A valid list's lengths all fit the thirty-two bits the list writes a length
    in: the ceiling is below `2 ^ 32`, so every length a list states is one a
    reader of its bytes can hold. -/
theorem valid_lengths_fit_the_wire (es : List Entry) (h : Valid es)
    (e : Entry) (he : e ∈ es) : e.len < 2 ^ 32 := by
  have hle : e.len ≤ CEILING := (h e he).2
  have hbound : CEILING < 2 ^ 32 := by decide
  omega

/-! ## 7. The value's id -/

/-- A numeric digest, standing in for BLAKE3, which the model does not compute. -/
abbrev Digest := List Nat → Nat

/-- A value's bytes. -/
abbrev Value := List Nat

/-- The pieces a cut of these lengths takes off a value, in order. -/
def pieces (v : Value) : List Nat → List Value
  | [] => []
  | len :: lens => v.take len :: pieces (v.drop len) lens

/-- These lengths cut `v`: gluing the pieces back gives exactly its bytes, so no
    byte is missing and none is in two pieces. -/
def Cuts (v : Value) (lens : List Nat) : Prop := (pieces v lens).flatten = v

/-- A value's id: the digest of all of its bytes and how many there are. Nothing
    of the cut that produced them is in it. -/
def valueId (digest : Digest) (v : Value) : Nat × Nat := (digest v, v.length)

/-- Two cuts of the same bytes are one value: of different lengths, into different
    pieces, they give the same id, which is why a reader that holds the bytes
    under any cut holds them under this one. -/
theorem valueId_cut_independent (digest : Digest) (v : Value)
    (lens lens' : List Nat) (h : Cuts v lens) (h' : Cuts v lens') :
    (digest (pieces v lens).flatten, (pieces v lens).flatten.length)
        = (digest (pieces v lens').flatten, (pieces v lens').flatten.length) := by
  rw [h, h']

/-- One piece of the whole value is a cut of it, so a value nothing was cut from
    at all still has its id. -/
theorem cuts_whole (v : Value) : Cuts v [v.length] := by
  simp [Cuts, pieces]

/-! ## 8. Every byte of a list's wire

Sections 1 to 7 model the fields a list holds; this section models the bytes
themselves. Rust anchors: `crates/foundation/pieces/src/list.rs` `PieceList::encode`
and `PieceList::decode`; `crates/foundation/pieces/src/cutter/spec.rs`
`CutSpecWire`, whose seven single-letter keys are the map's keys here.

`encodeBytes` is the writer and `decodeBytes` is the reader. Every number goes
through one pair of functions, `natWire` and `natRead`, so a piece's length, the
count of pieces and a spec's sizes all take the fewest bytes they state with.
`decodeBytes_encodeBytes` is the round trip, `decodeBytes_canonical` is why a
list has one byte string, and `encodeBytes_injective` is why two lists with one
root are one list.
-/

namespace Cbor

/-- The widest number a list writes: two to the thirty-two. A piece's length, a
    count of pieces and every size a spec states fit it, so no head carries more
    than four bytes of payload. -/
def WIDEST : Nat := 4294967296

/-- The hash a list names for its pieces, as the text the list states. -/
def PIECE_HASH : String := "blake3"

/-- The codec a piece's bytes are in: raw, so a piece hashes what it holds. -/
def RAW_CODEC : Nat := 85

/-- The cut the crate's default is, in the fields a list writes. -/
def DEFAULT_SPEC : CutSpec := ⟨"fastcdc", 1, 1, (65536, 131072, 524288), "fastcdc-2020"⟩

/-- A number's bytes: a head whose low five bits say how wide the number is,
    then the number, most significant byte first, in as few as it takes.
    `major` picks the type — 0 an integer, 2 a byte string, 3 a text, 4 an array,
    5 a map — so every number in a list goes through here and nowhere else. -/
def natWire (major n : Nat) : List Nat :=
  let m := major * 32
  if n < 24 then [m + n]
  else if n < 256 then [m + 24, n]
  else if n < 65536 then [m + 25, n / 256, n % 256]
  else [m + 26, n / 16777216, n / 65536 % 256, n / 256 % 256, n % 256]

/-- Read a number of a major type, with the bytes left over. Every width up to
    four bytes is read, however wide or narrow the number needed: a number
    written wider than it needs is caught by the re-write `decodeBytes` ends with
    (`decodeBytes_canonical`), not here. -/
def natRead (major : Nat) : List Nat → Option (Nat × List Nat)
  | [] => none
  | b :: rest =>
    if b / 32 ≠ major then none
    else if b % 32 < 24 then some (b % 32, rest)
    else if b % 32 = 24 then
      (match rest with
       | p :: r => some (p, r)
       | [] => none)
    else if b % 32 = 25 then
      (match rest with
       | p :: q :: r => some (p * 256 + q, r)
       | _ => none)
    else if b % 32 = 26 then
      (match rest with
       | p :: q :: s :: t :: r => some (p * 16777216 + q * 65536 + s * 256 + t, r)
       | _ => none)
    else none

/-- A number written by `natWire` reads back as that number, leaving what
    follows it: the head says its own width, so the next field is never read as
    part of this one. -/
theorem natRead_natWire (major n : Nat) (rest : List Nat) :
    natRead major (natWire major n ++ rest) = some (n, rest) := by
  unfold natWire
  by_cases h0 : n < 24
  · rw [if_pos h0, List.singleton_append]
    simp only [natRead, if_neg (by omega : ¬ (major * 32 + n) / 32 ≠ major)]
    rw [if_pos (by omega : (major * 32 + n) % 32 < 24)]
    simp [show (major * 32 + n) % 32 = n by omega]
  · by_cases h1 : n < 256
    · rw [if_neg h0, if_pos h1]
      simp only [natRead, List.cons_append,
        if_neg (by omega : ¬ (major * 32 + 24) / 32 ≠ major),
        if_neg (by omega : ¬ (major * 32 + 24) % 32 < 24)]
      rw [if_pos (by omega : (major * 32 + 24) % 32 = 24)]
      simp
    · by_cases h2 : n < 65536
      · rw [if_neg h0, if_neg h1, if_pos h2]
        simp only [natRead, List.cons_append,
          if_neg (by omega : ¬ (major * 32 + 25) / 32 ≠ major),
          if_neg (by omega : ¬ (major * 32 + 25) % 32 < 24),
          if_neg (by omega : ¬ (major * 32 + 25) % 32 = 24)]
        rw [if_pos (by omega : (major * 32 + 25) % 32 = 25)]
        simp
        omega
      · rw [if_neg h0, if_neg h1, if_neg h2]
        simp only [natRead, List.cons_append,
          if_neg (by omega : ¬ (major * 32 + 26) / 32 ≠ major),
          if_neg (by omega : ¬ (major * 32 + 26) % 32 < 24),
          if_neg (by omega : ¬ (major * 32 + 26) % 32 = 24),
          if_neg (by omega : ¬ (major * 32 + 26) % 32 = 25)]
        rw [if_pos (by omega : (major * 32 + 26) % 32 = 26)]
        simp
        omega

/-- A number's head takes one byte under twenty-four, two under a byte, three
    under two and five above. -/
theorem natWire_length (major n : Nat) :
    (natWire major n).length =
      (if n < 24 then 1 else if n < 256 then 2 else if n < 65536 then 3 else 5) := by
  unfold natWire
  by_cases h0 : n < 24 <;> by_cases h1 : n < 256 <;> by_cases h2 : n < 65536 <;>
    simp [h0, h1, h2]

/-- A name, a key or the piece hash as a list writes it: how many characters it
    has, then them. The count first is what keeps `fastcdc` from being read into
    the field after it. -/
def textWire (s : String) : List Nat := natWire 3 (chars s).length ++ chars s

/-- Whether a run of bytes is a text the model reads: ASCII, where a character's
    number is the byte Rust writes for it (`chars_utf8Bytes`). -/
def asciiBytes (bs : List Nat) : Bool := bs.all fun b => decide (b < 128)

/-- Read a text off the front, with the bytes left over. A run holding a byte of
    128 or more is refused: that is a character UTF-8 writes as several bytes,
    which Rust's reader reads and this model does not state. -/
def textRead (bs : List Nat) : Option (String × List Nat) :=
  match natRead 3 bs with
  | none => none
  | some (len, rest) =>
    if len ≤ rest.length then
      if asciiBytes (rest.take len) then
        some (String.mk ((rest.take len).map Char.ofNat), rest.drop len)
      else none
    else none

/-- RED for the ASCII check in `textRead`: the same bytes do read as a one-letter
    name, so without the check `decodeBytes` would read a text holding a byte
    Rust's UTF-8 reader refuses. -/
theorem textRead_refuses_nonAscii :
    natRead 3 (natWire 3 1 ++ [200]) = some (1, [200]) ∧
      textRead (natWire 3 1 ++ [200]) = none := by
  refine ⟨by decide, by decide⟩

/-- An ASCII text written by `textWire` reads back as that text: the cutter a
    list names is the cutter a reader reads. -/
theorem textRead_textWire (s : String) (hfit : (chars s).length < WIDEST) (h : ascii s)
    (rest : List Nat) : textRead (textWire s ++ rest) = some (s, rest) := by
  have hbytes : asciiBytes (chars s) = true := by
    unfold asciiBytes chars
    rw [List.all_eq_true]
    intro b hb
    obtain ⟨c, hc, rfl⟩ := List.mem_map.mp hb
    exact decide_eq_true (h c hc)
  unfold textRead textWire
  rw [List.append_assoc, natRead_natWire 3 _]
  simp only
  rw [if_pos (by simp), List.take_left, List.drop_left, if_pos hbytes]
  have hmap : (chars s).map Char.ofNat = s.toList := by
    simp only [chars]
    rw [List.map_map]
    exact List.map_id'' Char.ofNat_toNat s.toList
  have hmk : String.mk s.toList = s := by cases s; rfl
  rw [hmap, hmk]

/-- Read the key a list writes next, refusing any other: a list's map is read in
    the one order its keys are written in, so no other order reads as a list. -/
def keyRead (k : String) (bs : List Nat) : Option (List Nat) :=
  match textRead bs with
  | none => none
  | some (s, rest) => if s = k then some rest else none

/-- An ASCII key written by `textWire` reads back as that key and leaves what
    follows. -/
theorem keyRead_textWire (k : String) (hfit : (chars k).length < WIDEST) (hk : ascii k)
    (rest : List Nat) : keyRead k (textWire k ++ rest) = some rest := by
  unfold keyRead
  rw [textRead_textWire k hfit hk]
  simp

/-- A piece's hash as a list writes it: a byte string as wide as a hash is. -/
def hashWire (h : List Nat) : List Nat := natWire 2 h.length ++ h

/-- Read a hash: a byte string whose width is a hash's width, so a short or a
    long one is not a hash and is not read as one. -/
def hashRead (bs : List Nat) : Option (List Nat × List Nat) :=
  match natRead 2 bs with
  | none => none
  | some (len, rest) =>
    if len = HASH_BYTES then
      (if len ≤ rest.length then some (rest.take len, rest.drop len) else none)
    else none

/-- A hash written by `hashWire` reads back as that hash. -/
theorem hashRead_hashWire (h : List Nat) (hwidth : h.length = HASH_BYTES)
    (rest : List Nat) : hashRead (hashWire h ++ rest) = some (h, rest) := by
  unfold hashRead hashWire
  rw [List.append_assoc, natRead_natWire 2 h.length]
  dsimp only
  rw [if_pos hwidth, if_pos (by simp), List.take_left, List.drop_left]

/-- One piece as a list writes it: an array of two, the hash of its bytes and how
    many there are. -/
def entryWire (e : Entry) : List Nat :=
  natWire 4 2 ++ (hashWire e.hash ++ natWire 0 e.len)

/-- Read one piece, with the bytes left over. -/
def entryRead (bs : List Nat) : Option (Entry × List Nat) :=
  match natRead 4 bs with
  | some (2, rest) =>
    (match hashRead rest with
     | some (hash, rest1) =>
       (match natRead 0 rest1 with
        | some (len, rest2) => some (⟨hash, len⟩, rest2)
        | none => none)
     | none => none)
  | _ => none

/-- A piece written by `entryWire` reads back as that piece: a reader checks the
    bytes it is handed against the hash the list states, so the hash and the
    length both have to survive the wire. -/
theorem entryRead_entryWire (e : Entry) (hwidth : e.hash.length = HASH_BYTES)
    (_hlen : e.len < WIDEST) (rest : List Nat) :
    entryRead (entryWire e ++ rest) = some (e, rest) := by
  unfold entryRead entryWire
  rw [List.append_assoc, natRead_natWire 4 2]
  simp only [List.append_assoc, hashRead_hashWire e.hash hwidth,
    natRead_natWire 0 e.len]

/-- How many bytes a piece takes: an array head, a byte-string head, the
    thirty-two bytes of the hash, then the length's own head and bytes. -/
theorem entryWire_length (e : Entry) (hwidth : e.hash.length = HASH_BYTES) :
    (entryWire e).length =
      36 + (if e.len < 24 then 0 else if e.len < 256 then 1
        else if e.len < 65536 then 2 else 4) := by
  have h20 : (natWire 4 2).length = 1 := by decide
  have hh : (natWire 2 HASH_BYTES).length = 2 := by decide
  have h32 : HASH_BYTES = 32 := rfl
  unfold entryWire hashWire
  simp only [List.length_append, List.length_cons, List.length_nil, h20, hwidth, hh]
  unfold natWire
  simp only [List.length_append, List.length_cons, List.length_nil, h32]
  by_cases h0 : e.len < 24 <;> by_cases h1 : e.len < 256 <;>
    by_cases h2 : e.len < 65536 <;> simp [h0, h1, h2]

/-- A piece is thirty-six bytes for a length under twenty-four, thirty-seven up
    to one byte, thirty-eight up to two and forty above: four sizes, so a reader
    can add up a list without reading it. -/
theorem entryWire_sizes (e : Entry) (hwidth : e.hash.length = HASH_BYTES) :
    (entryWire e).length = 36 ∨ (entryWire e).length = 37 ∨
      (entryWire e).length = 38 ∨ (entryWire e).length = 40 := by
  have h := entryWire_length e hwidth
  by_cases h0 : e.len < 24
  · left; rw [h]; simp [h0]
  · by_cases h1 : e.len < 256
    · right; left; rw [h]; simp [h0, h1]
    · by_cases h2 : e.len < 65536
      · right; right; left; rw [h]; simp [h0, h1, h2]
      · right; right; right; rw [h]; simp [h0, h1, h2]

/-- The pieces as a list writes them: an array holding them all. -/
def entriesWire (es : List Entry) : List Nat := natWire 4 es.length ++ es.flatMap entryWire

/-- Read `n` pieces off the front, with the bytes left over. -/
def entriesRead : Nat → List Nat → Option (List Entry × List Nat)
  | 0, bs => some ([], bs)
  | Nat.succ n, bs =>
    match entryRead bs with
    | none => none
    | some (e, rest) =>
      match entriesRead n rest with
      | none => none
      | some (es, rest1) => some (e :: es, rest1)

/-- The pieces a list wrote read back in order, leaving whatever follows. -/
theorem entriesRead_entriesWire : ∀ (es : List Entry),
    (∀ e ∈ es, e.hash.length = HASH_BYTES ∧ e.len < WIDEST) → ∀ rest : List Nat,
    entriesRead es.length (es.flatMap entryWire ++ rest) = some (es, rest) := by
  intro es
  induction es with
  | nil => intro _ rest; simp [entriesRead]
  | cons e es ih =>
    intro hfits rest
    have he := hfits e (by simp)
    have htail : ∀ x ∈ es, x.hash.length = HASH_BYTES ∧ x.len < WIDEST :=
      fun x hx => hfits x (by simp [hx])
    have hrec := ih htail rest
    simp only [List.length_cons, List.flatMap_cons, List.append_assoc]
    show entriesRead (Nat.succ es.length) (entryWire e ++ (es.flatMap entryWire ++ rest))
      = some (e :: es, rest)
    simp only [entriesRead, entryRead_entryWire e he.1 he.2, hrec]

/-- The pieces as a list writes them, read back as those pieces. -/
theorem entriesRead_entriesWire_nil (es : List Entry)
    (hfits : ∀ e ∈ es, e.hash.length = HASH_BYTES ∧ e.len < WIDEST) :
    entriesRead es.length (es.flatMap entryWire) = some (es, []) := by
  have := entriesRead_entriesWire es hfits ([] : List Nat)
  simpa using this

/-- Read the pieces a list states: an array's head says how many, then they
    follow. -/
def entriesReadArray (bs : List Nat) : Option (List Entry × List Nat) :=
  match natRead 4 bs with
  | some (count, rest) => entriesRead count rest
  | none => none

/-- The pieces a list wrote read back as those pieces. -/
theorem entriesReadArray_entriesWire (es : List Entry)
    (hfits : ∀ e ∈ es, e.hash.length = HASH_BYTES ∧ e.len < WIDEST)
    (_hcount : es.length < WIDEST) (rest : List Nat) :
    entriesReadArray (entriesWire es ++ rest) = some (es, rest) := by
  unfold entriesReadArray entriesWire
  rw [List.append_assoc, natRead_natWire 4 es.length]
  dsimp only
  exact entriesRead_entriesWire es hfits rest

/-- A cut spec as a list writes it: seven keys in the order the map states them,
    the average, the cutter, the gear, the minimum, the normalization level, the
    version and the maximum. -/
def specWire (s : CutSpec) : List Nat :=
  natWire 5 7 ++
    (textWire "a" ++ natWire 0 s.sizes.2.1 ++
      (textWire "c" ++ textWire s.cutter ++
        (textWire "g" ++ textWire s.gear ++
          (textWire "i" ++ natWire 0 s.sizes.1 ++
            (textWire "n" ++ natWire 0 s.normalization ++
              (textWire "v" ++ natWire 0 s.version ++
                (textWire "x" ++ natWire 0 s.sizes.2.2)))))))

/-- Read a cut spec: its seven keys in order, each read as the spec states it. -/
def specRead (bs : List Nat) : Option (CutSpec × List Nat) :=
  match natRead 5 bs with
  | some (7, rest) =>
    (match keyRead "a" rest with
     | some rest1 =>
       (match natRead 0 rest1 with
        | some (av, rest2) =>
          (match keyRead "c" rest2 with
           | some rest3 =>
             (match textRead rest3 with
              | some (cutter, rest4) =>
                (match keyRead "g" rest4 with
                 | some rest5 =>
                   (match textRead rest5 with
                    | some (gear, rest6) =>
                      (match keyRead "i" rest6 with
                       | some rest7 =>
                         (match natRead 0 rest7 with
                          | some (lo, rest8) =>
                            (match keyRead "n" rest8 with
                             | some rest9 =>
                               (match natRead 0 rest9 with
                                | some (normalization, rest10) =>
                                  (match keyRead "v" rest10 with
                                   | some rest11 =>
                                     (match natRead 0 rest11 with
                                      | some (version, rest12) =>
                                        (match keyRead "x" rest12 with
                                         | some rest13 =>
                                           (match natRead 0 rest13 with
                                            | some (hi, rest14) =>
                                              some (⟨cutter, version, normalization,
                                                (lo, av, hi), gear⟩, rest14)
                                            | none => none)
                                         | none => none)
                                      | none => none)
                                   | none => none)
                                | none => none)
                             | none => none)
                          | none => none)
                       | none => none)
                    | none => none)
                 | none => none)
              | none => none)
           | none => none)
        | none => none)
     | none => none)
  | _ => none

/-- A cut spec written by `specWire` reads back as that spec: the cutter's name,
    its version, its normalization level, its three sizes and its gear table all
    survive the wire, so a reader re-cuts exactly the way the writer cut. -/
theorem specRead_specWire (s : CutSpec) (rest : List Nat)
    (hc : (chars s.cutter).length < WIDEST) (hg : (chars s.gear).length < WIDEST)
    (hca : ascii s.cutter) (hga : ascii s.gear)
    (_hv : s.version < WIDEST) (_hn : s.normalization < WIDEST)
    (_hlo : s.sizes.1 < WIDEST) (_hav : s.sizes.2.1 < WIDEST)
    (_hhi : s.sizes.2.2 < WIDEST) :
    specRead (specWire s ++ rest) = some (s, rest) := by
  unfold specRead specWire
  simp only [List.append_assoc, natRead_natWire 5 7,
    keyRead_textWire "a" (by decide) (by decide), natRead_natWire 0 s.sizes.2.1,
    keyRead_textWire "c" (by decide) (by decide), textRead_textWire s.cutter hc hca,
    keyRead_textWire "g" (by decide) (by decide), textRead_textWire s.gear hg hga,
    keyRead_textWire "i" (by decide) (by decide), natRead_natWire 0 s.sizes.1,
    keyRead_textWire "n" (by decide) (by decide), natRead_natWire 0 s.normalization,
    keyRead_textWire "v" (by decide) (by decide), natRead_natWire 0 s.version,
    keyRead_textWire "x" (by decide) (by decide), natRead_natWire 0 s.sizes.2.2]

/-- A list as it is written: a map of five, the cut spec under `c`, the pieces
    under `e`, the piece hash under `h`, the piece codec under `k` and the layout
    version under `v`, in that order. This is the bytes the root hashes. -/
def encodeBytes (l : PieceListWire) : List Nat :=
  natWire 5 5 ++
    (textWire "c" ++ specWire l.spec ++
      (textWire "e" ++ entriesWire l.entries ++
        (textWire "h" ++ textWire PIECE_HASH ++
          (textWire "k" ++ natWire 0 RAW_CODEC ++
            (textWire "v" ++ natWire 0 LIST_VERSION)))))

/-- Read a list: its five keys in order, the spec, the pieces, the piece hash,
    the piece codec and the layout version. -/
def readWire (bs : List Nat) : Option (PieceListWire × List Nat) :=
  match natRead 5 bs with
  | some (5, rest) =>
    (match keyRead "c" rest with
     | some rest1 =>
       (match specRead rest1 with
        | some (spec, rest2) =>
          (match keyRead "e" rest2 with
           | some rest3 =>
             (match entriesReadArray rest3 with
              | some (entries, rest4) =>
                (match keyRead "h" rest4 with
                 | some rest5 =>
                   (match textRead rest5 with
                    | some (hash, rest6) =>
                      (match keyRead "k" rest6 with
                       | some rest7 =>
                         (match natRead 0 rest7 with
                          | some (codec, rest8) =>
                            (match keyRead "v" rest8 with
                             | some rest9 =>
                               (match natRead 0 rest9 with
                                | some (version, rest10) =>
                                  if hash = PIECE_HASH then
                                    (if codec = RAW_CODEC then
                                      (if version = LIST_VERSION then
                                        some (⟨spec, entries⟩, rest10) else none)
                                      else none)
                                  else none
                                | none => none)
                             | none => none)
                          | none => none)
                       | none => none)
                    | none => none)
                 | none => none)
              | none => none)
           | none => none)
        | none => none)
     | none => none)
  | _ => none

/-- The list a reader may read, as a proposition: every hash is a hash's width,
    every length fits the four bytes a list writes it in and is a length a piece
    may hold, every size fits those bytes, and the names are names. What is left
    out of these bytes is not a list a writer writes, so a reader that holds a
    list to them reads only real lists. -/
structure WellFormed (l : PieceListWire) : Prop where
  hashes : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES
  lens : ∀ e ∈ l.entries, e.len < WIDEST
  lengths : Valid l.entries
  count : l.entries.length < WIDEST
  cutterAscii : ascii l.spec.cutter
  gearAscii : ascii l.spec.gear
  cutter : (chars l.spec.cutter).length < WIDEST
  gear : (chars l.spec.gear).length < WIDEST
  version : l.spec.version < WIDEST
  normalization : l.spec.normalization < WIDEST
  minimum : l.spec.sizes.1 < WIDEST
  average : l.spec.sizes.2.1 < WIDEST
  maximum : l.spec.sizes.2.2 < WIDEST

/-- A list written by `encodeBytes`, followed by whatever else, reads back as that
    list with the rest left over: the same cut, the same pieces in the same
    order, under the same layout version. -/
theorem readWire_encodeBytes_append (l : PieceListWire) (hw : WellFormed l) (rest : List Nat) :
    readWire (encodeBytes l ++ rest) = some (l, rest) := by
  have hfits : ∀ e ∈ l.entries, e.hash.length = HASH_BYTES ∧ e.len < WIDEST :=
    fun e he => ⟨hw.hashes e he, hw.lens e he⟩
  unfold readWire
  rw [encodeBytes, List.append_assoc, natRead_natWire 5 5]
  simp only [List.append_assoc, keyRead_textWire "c" (by decide) (by decide),
    specRead_specWire l.spec _ hw.cutter hw.gear hw.cutterAscii hw.gearAscii
      hw.version hw.normalization hw.minimum hw.average hw.maximum,
    keyRead_textWire "e" (by decide) (by decide),
    entriesReadArray_entriesWire l.entries hfits hw.count,
    keyRead_textWire "h" (by decide) (by decide),
    textRead_textWire PIECE_HASH (by decide) (by decide),
    keyRead_textWire "k" (by decide) (by decide), natRead_natWire 0 RAW_CODEC,
    keyRead_textWire "v" (by decide) (by decide), natRead_natWire 0 LIST_VERSION,
    if_true, if_true, if_true]

/-- A list written by `encodeBytes` reads back as that list. -/
theorem readWire_encodeBytes (l : PieceListWire) (hw : WellFormed l) :
    readWire (encodeBytes l) = some (l, []) := by
  have := readWire_encodeBytes_append l hw ([] : List Nat)
  simpa using this

/-- Read a list from its bytes, as the crate reads one: the fields, a piece of no
    bytes or of more than the cutter's ceiling refused as the crate's `Entry::new`
    refuses one, then the bytes the list re-writes from them must be the bytes it
    was handed. That last check is where a number written wider than it needs is
    refused, and where bytes past the last piece are refused. -/
def decodeBytes (bs : List Nat) : Option PieceListWire :=
  match readWire bs with
  | some (l, []) =>
    if valid l.entries then (if encodeBytes l = bs then some l else none) else none
  | _ => none

/-- A list reads back as the list it was written from: the wire round-trips, so
    the bytes a writer writes are bytes a reader reads as the same list. -/
theorem decodeBytes_encodeBytes (l : PieceListWire) (hw : WellFormed l) :
    decodeBytes (encodeBytes l) = some l := by
  unfold decodeBytes
  rw [readWire_encodeBytes l hw]
  have hvalid : valid l.entries = true := by
    unfold valid
    rw [List.all_eq_true]
    intro e he
    have hlen := hw.lengths e he
    unfold validLen
    simp [hlen.1, hlen.2]
  simp [hvalid]

/-- The only bytes that read as a list are that list's own bytes: a reader never
    takes one byte string for a list another byte string states, so a root names
    one list and no second one. This is the canonical encoding the crate keeps by
    re-writing what it read. -/
theorem decodeBytes_canonical (bs : List Nat) (l : PieceListWire) (h : decodeBytes bs = some l) :
    bs = encodeBytes l := by
  unfold decodeBytes at h
  split at h
  · next l' rest =>
    split at h
    · next _valid =>
      split at h
      · next hsame => simp only [Option.some.injEq] at h; subst h; exact hsame.symm
      · simp at h
    · simp at h
  · simp at h

/-- A list's bytes are the only bytes that read as it: reading gives the list
    exactly when the bytes are the ones the list writes. -/
theorem decodeBytes_iff (bs : List Nat) (l : PieceListWire) (hw : WellFormed l) :
    decodeBytes bs = some l ↔ bs = encodeBytes l := by
  constructor
  · exact decodeBytes_canonical bs l
  · intro h; rw [h]; exact decodeBytes_encodeBytes l hw

/-- Two lists with the same bytes are one list: the cut, the pieces and the
    version all survive, so agreeing on a root is agreeing on the whole of what
    a list states. -/
theorem encodeBytes_injective (l l' : PieceListWire) (hw : WellFormed l)
    (hw' : WellFormed l') (h : encodeBytes l = encodeBytes l') : l = l' := by
  have hl := decodeBytes_encodeBytes l hw
  rw [h, decodeBytes_encodeBytes l' hw'] at hl
  exact (Option.some.inj hl).symm

/-- Bytes past a list's last piece are refused: a reader tells a whole list from
    one with something appended, so bytes nobody wrote are not read as a list. -/
theorem decodeBytes_trailing (l : PieceListWire) (hw : WellFormed l) (extra : List Nat)
    (hne : extra ≠ []) : decodeBytes (encodeBytes l ++ extra) = none := by
  unfold decodeBytes
  rw [readWire_encodeBytes_append l hw extra]
  simp [hne]

/-- The empty list as the crate writes it, byte for byte: a map of five, the
    default cut under `c`, no pieces under `e`, `blake3` under `h`, raw under `k`
    and layout one under `v`. This is the golden file's first case, and it is
    what "a list's bytes" means here. -/
theorem empty_list_bytes :
    encodeBytes ⟨DEFAULT_SPEC, []⟩ = [
       0xa5, 0x61, 0x63, 0xa7, 0x61, 0x61, 0x1a, 0x00, 0x02, 0x00,
       0x00, 0x61, 0x63, 0x67, 0x66, 0x61, 0x73, 0x74, 0x63, 0x64,
       0x63, 0x61, 0x67, 0x6c, 0x66, 0x61, 0x73, 0x74, 0x63, 0x64,
       0x63, 0x2d, 0x32, 0x30, 0x32, 0x30, 0x61, 0x69, 0x1a, 0x00,
       0x01, 0x00, 0x00, 0x61, 0x6e, 0x01, 0x61, 0x76, 0x01, 0x61,
       0x78, 0x1a, 0x00, 0x08, 0x00, 0x00, 0x61, 0x65, 0x80, 0x61,
       0x68, 0x66, 0x62, 0x6c, 0x61, 0x6b, 0x65, 0x33, 0x61, 0x6b,
       0x18, 0x55, 0x61, 0x76, 0x01] := by
  decide

/-- The empty list is seventy-five bytes, the number the crate's own test pins. -/
theorem empty_list_length : (encodeBytes ⟨DEFAULT_SPEC, []⟩).length = 75 := by
  rw [empty_list_bytes]
  decide

/-- A piece is thirty-six bytes, so a list of one piece is a hundred and eleven:
    the next number the crate's own test pins. -/
theorem one_piece_list_length :
    (encodeBytes ⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, 5⟩]⟩).length = 111 := by
  decide

/-- A number's head is read whatever width it was written in: a count written in
    two bytes rather than the one it needs reads back the same number, so reading
    alone cannot tell a list from a widened one. -/
theorem natRead_reads_wide : natRead 4 [0x98, 0x00] = some (0, []) := by decide

/-- The same number as a writer writes it: one byte, not two. -/
theorem natWire_narrow : natWire 4 0 = [0x80] := by decide

/-- The empty list, with its piece count written in two bytes rather than one. -/
def widenedEmptyList : List Nat :=
  natWire 5 5 ++
    (textWire "c" ++ specWire DEFAULT_SPEC ++
      (textWire "e" ++ (0x98 :: 0x00 ::
        (textWire "h" ++ textWire PIECE_HASH ++
          (textWire "k" ++ natWire 0 RAW_CODEC ++
            (textWire "v" ++ natWire 0 LIST_VERSION))))))

/-- RED for `decodeBytes_canonical`: the widened bytes do read as the empty list, and
    `decodeBytes` still refuses them, because the list they read as does not write
    them. Without the re-write `decodeBytes` ends with, one list would have two byte
    strings and so two roots. -/
theorem decodeBytes_refuses_widened :
    readWire widenedEmptyList = some (⟨DEFAULT_SPEC, []⟩, []) ∧
      decodeBytes widenedEmptyList = none := by
  refine ⟨by decide, by decide⟩

/-- RED for the validity check in `decodeBytes`: the same entry bytes do read as a
    piece of no bytes, and the reader refuses them as the crate's `Entry::new`
    does. Without the check `decodeBytes` would take a list the crate cannot
    hold, and its round trip would range over such lists. -/
theorem decodeBytes_refuses_empty_entry :
    readWire (encodeBytes ⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, 0⟩]⟩) =
      some (⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, 0⟩]⟩, []) ∧
      decodeBytes (encodeBytes ⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, 0⟩]⟩) = none := by
  refine ⟨by decide, by decide⟩

/-- RED for the same check at the ceiling: a piece of one byte more than a piece
    may hold reads as an entry and is refused as a list. -/
theorem decodeBytes_refuses_over_ceiling :
    readWire (encodeBytes ⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, CEILING + 1⟩]⟩) =
      some (⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, CEILING + 1⟩]⟩, []) ∧
      decodeBytes (encodeBytes ⟨DEFAULT_SPEC, [⟨List.replicate HASH_BYTES 0, CEILING + 1⟩]⟩) = none := by
  refine ⟨by decide, by decide⟩

/-- A list whose gear table is named by one character of number 200, which the
    model writes as that one number and Rust writes as two UTF-8 bytes. -/
def nonAsciiGearSpec : CutSpec :=
  ⟨"fastcdc", 1, 1, (65536, 131072, 524288), String.mk [Char.ofNat 200]⟩

/-- The model reads no list naming a cutter or gear table outside ASCII: Rust's
    reader takes a UTF-8 text there, and this one refuses the bytes instead of
    reading a name Rust would not (`textRead_refuses_nonAscii`). The model states
    less than the crate reads, and the round trips take ASCII names, which
    `WellFormed` carries. -/
theorem decodeBytes_refuses_nonAscii :
    decodeBytes (encodeBytes ⟨nonAsciiGearSpec, []⟩) = none := by
  decide

end Cbor

end PieceList

#print axioms PieceList.chars_utf8Bytes
#print axioms PieceList.ascii_length_utf8ByteSize
#print axioms PieceList.readString_bytes
#print axioms PieceList.readSpec_bytes
#print axioms PieceList.decode_encode
#print axioms PieceList.spec_survives_decode
#print axioms PieceList.encode_injective
#print axioms PieceList.Cbor.decodeBytes_canonical
#print axioms PieceList.Cbor.decodeBytes_encodeBytes
#print axioms PieceList.Cbor.encodeBytes_injective
#print axioms PieceList.Cbor.decodeBytes_refuses_empty_entry
#print axioms PieceList.Cbor.decodeBytes_refuses_over_ceiling
#print axioms PieceList.Cbor.decodeBytes_refuses_widened
#print axioms PieceList.Cbor.textRead_refuses_nonAscii
#print axioms PieceList.Cbor.decodeBytes_refuses_nonAscii
#print axioms PieceList.Cbor.entryWire_sizes
#print axioms PieceList.Cbor.empty_list_length
#print axioms PieceList.decode_trailing
#print axioms PieceList.decode_refuses_empty_entry
#print axioms PieceList.neg_decode_reads_empty_entry
#print axioms PieceList.decode_refuses_over_ceiling
#print axioms PieceList.locate_iff
#print axioms PieceList.locate_inside
#print axioms PieceList.locate_absolute
#print axioms PieceList.region_some_iff
#print axioms PieceList.region_first_le_last
#print axioms PieceList.region_inside
#print axioms PieceList.root_commits
#print axioms PieceList.neg_constant_digest_collides
#print axioms PieceList.valid_total_ge_length
#print axioms PieceList.valid_lengths_fit_the_wire
#print axioms PieceList.valueId_cut_independent
#print axioms PieceList.cuts_whole
