/-!
# PieceLayout — how a piece's bytes sit under its keys: whole under the piece
# key, or a header there and parts under the part keys

The story, in plain words. A piece of a value is either small enough to be
stored whole under its own key, or it is split into parts of a fixed size, with
a small header under the piece key that says how long the piece is and how long
a part is. Every stored value starts with two bytes — a format version and a
tag — so a reader can never mistake a whole piece for a header, even when the
piece's own first bytes happen to be that very header.

Who acts: the writer, which stores a piece whole or splits it and writes the
header and the parts; the reader, which is handed bytes under a piece key and
must know what they are — a whole piece, a header naming the piece's parts, or
something it refuses.

What must never happen:

* bytes read back as a piece other than the one written, so a reader is handed
  the wrong piece;
* two different pieces stored as the same bytes, so a key names one piece and
  holds another — which is why a varint is refused unless it is the shortest
  encoding of its value, so no padded header names a second byte string for one
  piece;
* a whole piece read as a header, or a header read as a whole piece, so a small
  piece of a value becomes a description of a split one;
* a header naming a part length other than this format's, so the parts of one
  piece are cut at another size than its siblings', and a reader asking for a
  byte range reads the wrong part;
* a byte of a split piece in no part or in two parts, so reassembling the parts
  gives something other than the piece.

Rust anchors: `crates/engine/storage/src/stores/piece_layout.rs` `VERSION`,
`WHOLE`, `HEADER`, `TAG_LEN`, `PART_LEN`, `CAP`, `MAX_PIECE_LEN`, `LayoutError`,
`encode_whole`, `decode_whole`, `Header`, `Header::encode`, `decode_header`,
`Placement`, `Placement::part_bytes`, `place`, `place_at`, `fits_whole`,
`part_count`, `push_leb128`, `read_leb128`.

What it trusts:

* that `MAX_PIECE_LEN` is the crate's `MAX_SIZE_CEILING`, which
  `crates/foundation/pieces/src/cutter/sizes.rs` states and the crate's own
  tests pin.

Correspondence note: the model counts bytes as `Nat` elements of a list, where
the code counts them in a `Vec<u8>`. Each element here is one byte's value, so
the arithmetic is the code's, but the model does not spell out eight-bit
truncation: `push_leb128` masks with `0x7f` where the model reduces modulo 128,
and the two agree for every number a header may name.

Correspondence note: `read_leb128` refuses a varint that overflows a `u64` with
`LayoutError::Overflow`, a check this model does not repeat, because every length
it reads is bounded by `MAX_PIECE_LEN` and every part length by `PART_LEN`, both
far inside sixty-four bits. That check is pinned by
`piece_layout_tests.rs` `a_header_is_refused_when_its_fields_are_not_this_formats`.

Correspondence note: `read_leb128` reports a varint's length and its caller
slices the rest; the model's `readLeb128` hands back the bytes after the varint
instead, which states the same thing without arithmetic on offsets.

Correspondence note: `part_count` in the code guards its divisor with
`part_len.max(1)`; the model divides by `partLen` directly, because its only
caller, `place`, passes `PART_LEN`, which is not zero.

Correspondence note: a `Header` in the code also holds `count`, which
`Header::encode` never writes — `decode_header` recomputes it from the length and
`PART_LEN`. The model leaves it out, so the round trip below covers exactly the
bytes a header is stored as.
-/

namespace PieceLayout

/-! ## 1. The constants of the format -/

/-- The format version every stored piece starts with — the first of its two tag
    bytes: `piece_layout.rs` `VERSION`. -/
def VERSION : Nat := 1

/-- The tag of a piece stored whole under its piece key: `piece_layout.rs`
    `WHOLE`. -/
def WHOLE : Nat := 0

/-- The tag of a part header stored under its piece key: `piece_layout.rs`
    `HEADER`. -/
def HEADER : Nat := 1

/-- The version byte and the tag byte a stored value starts with:
    `piece_layout.rs` `TAG_LEN`. -/
def TAG_LEN : Nat := 2

/-- The bytes each part of a split piece holds — a constant of the format, never
    a setting, so the bytes under a piece key do not depend on the node that
    wrote them: `piece_layout.rs` `PART_LEN`. -/
def PART_LEN : Nat := 192 * 1024

/-- The most bytes one stored value holds, a whole piece's tag and bytes or a
    part alike: `piece_layout.rs` `CAP`, which is `PART_LEN`. -/
def CAP : Nat := PART_LEN

/-- The longest piece there is, past which bytes are no piece:
    `piece_layout.rs` `MAX_PIECE_LEN`, the crate's `MAX_SIZE_CEILING` of four
    mebibytes. -/
def MAX_PIECE_LEN : Nat := 4 * 1024 * 1024

/-- Whether a piece of `len` bytes and its tag fit one stored value of `cap`
    bytes: `piece_layout.rs` `fits_whole`, which asks `len <= cap - TAG_LEN`. -/
def fitsWhole (len cap : Nat) : Bool := decide (len + TAG_LEN ≤ cap)

/-- How many parts a piece of `len` bytes has at `partLen` bytes a part:
    `piece_layout.rs` `part_count`, which divides `len` by the part length
    rounding up. -/
def partCount (len partLen : Nat) : Nat := (len + partLen - 1) / partLen

/-- What a stored piece's bytes are refused for: `piece_layout.rs`
    `LayoutError`, variant by variant, for the ones this model reaches. -/
inductive LayoutError where
  /-- The bytes name a format version this code does not write. -/
  | version (v : Nat)
  /-- The bytes end before the tag, or before a varint's terminating byte. -/
  | truncated
  /-- Bytes follow a header that names nothing. -/
  | trailing (count : Nat)
  /-- A varint is not the shortest encoding of its value, so it would name a
      second byte string for one piece. -/
  | varintNotMinimal
  /-- A header names a part length of zero, which names no boundary. -/
  | zeroPartLen
  /-- A header names a part length this format does not write. -/
  | partLen (n : Nat)
  /-- A header names a length this format stores whole. -/
  | whole (len : Nat)
  /-- A header names more bytes than a piece may be, or a stored value holds
      more bytes than the cap. -/
  | tooBig (len ceiling : Nat)
  /-- The bytes are tagged as a whole piece, not a header. -/
  | notHeader
  /-- The bytes are tagged as a header, not a whole piece. -/
  | notWhole
  deriving DecidableEq, Repr

/-- The part length is a hundred and ninety-two kibibytes, the format's own
    number and the same on every node that writes a piece. -/
theorem part_len_is_the_formats : PART_LEN = 196608 := by
  -- Reduce the arithmetic the constant is written as.
  decide

/-- The cap is the part length, so a stored value holds exactly one part: the
    layout is the format's and never a node's setting — `piece_layout.rs` `CAP`,
    which the crate's own test `the_layout_is_the_formats_not_a_nodes` pins. -/
theorem cap_is_the_part_len : CAP = PART_LEN := by
  -- The two are the same constant.
  rfl

/-! ## 2. The canonical varint -/

/-- `n` as an unsigned LEB128 varint, least significant group first with the
    continuation bit set on every byte but the last: `piece_layout.rs`
    `push_leb128`, which loops shifting the value right by seven. -/
def pushLeb128 (n : Nat) : List Nat :=
  if n < 128 then [n] else (n % 128 + 128) :: pushLeb128 (n / 128)
termination_by n
decreasing_by
  -- The next group is a hundred-and-twenty-eighth of this one, so the loop ends.
  omega

/-- The value the varint bytes `bs` state, read least significant group first:
    the arithmetic `read_leb128` performs as it shifts each group into place. -/
def lebValue : List Nat → Nat
  | [] => 0
  | b :: bs => b % 128 + 128 * lebValue bs

/-- The value a varint's bytes state is the value that was written: reading back
    `pushLeb128 n` gives `n`, so two different numbers never share a varint. -/
theorem lebValue_pushLeb128 (n : Nat) : lebValue (pushLeb128 n) = n := by
  -- Walk the encoder's own recursion, one group at a time.
  induction n using pushLeb128.induct with
  | case1 x hx =>
    -- One group holds the whole value, since it is under a hundred and
    -- twenty-eight.
    rw [show pushLeb128 x = [x] from by rw [pushLeb128.eq_def]; simp [hx]]
    simp only [lebValue, Nat.mul_zero, Nat.add_zero]
    exact Nat.mod_eq_of_lt hx
  | case2 x hx ih =>
    -- The low seven bits, then the rest of the value scaled by a hundred and
    -- twenty-eight, which is where the group was shifted from.
    rw [show pushLeb128 x = (x % 128 + 128) :: pushLeb128 (x / 128) from by
      rw [pushLeb128.eq_def]; simp [hx]]
    have hmask : (x % 128 + 128) % 128 = x % 128 := by omega
    simp only [lebValue, hmask, ih]
    omega

/-- A varint's bytes are a run of continuation bytes, each carrying a group, and
    one last byte without the continuation bit — the shape `read_leb128` walks,
    and the shape the encoder writes. The last byte is a zero group only when the
    value is zero, which is what tells a padded encoding from the shortest one. -/
theorem pushLeb128_shape (n : Nat) :
    ∃ (front : List Nat) (last : Nat),
      pushLeb128 n = front ++ [last] ∧ (∀ b ∈ front, 128 ≤ b) ∧ last < 128 ∧
        (n = 0 ∨ last ≠ 0) := by
  -- Walk the encoder's own recursion, carrying the split forward.
  induction n using pushLeb128.induct with
  | case1 x hx =>
    -- One group, and no continuation byte at all.
    refine ⟨[], x, ?_, ?_, hx, ?_⟩
    · -- A single group is that group alone.
      rw [show pushLeb128 x = [x] from by rw [pushLeb128.eq_def]; simp [hx]]
      simp
    · -- There is no continuation byte to check.
      intro b hb
      simp at hb
    · -- Zero or not, the disjunction names the case.
      by_cases hzero : x = 0
      · exact Or.inl hzero
      · exact Or.inr hzero
  | case2 x hx ih =>
    -- The low group carries the continuation bit, and the rest splits as the
    -- induction hypothesis says.
    obtain ⟨front, last, hsplit, hcont, hlast, hcanon⟩ := ih
    refine ⟨(x % 128 + 128) :: front, last, ?_, ?_, hlast, Or.inr ?_⟩
    · -- The bytes are the low group, then the split the recursion gave.
      rw [show pushLeb128 x = (x % 128 + 128) :: pushLeb128 (x / 128) from by
        rw [pushLeb128.eq_def]; simp [hx], hsplit]
      rfl
    · -- Every continuation byte is at least a hundred and twenty-eight.
      intro b hb
      rcases List.mem_cons.mp hb with rfl | hb'
      · omega
      · exact hcont b hb'
    · -- The value is not zero, so the last group is not a zero group.
      rcases hcanon with hzero | hne
      · omega
      · exact hne

/-- Read one varint off the front of `bytes`: its continuation bytes, the byte
    that ends it, and the bytes after it. A `none` means the bytes ran out while
    the continuation bit was still set — `piece_layout.rs` `read_leb128`, which
    answers `LayoutError::Truncated` there. -/
def readVarint : List Nat → Option (List Nat × Nat × List Nat)
  | [] => none
  | b :: bs =>
    if b < 128 then
      -- This byte ends the varint; nothing continued it.
      some ([], b, bs)
    else
      -- This byte continues into the rest, so it belongs to the front.
      match readVarint bs with
      | none => none
      | some (front, last, rest) => some (b :: front, last, rest)

/-- The varint a run of continuation bytes and a final byte read to is exactly
    those bytes: a byte with the continuation bit set reads on into the rest, and
    a byte without it ends the varint. -/
theorem readVarint_continuation : ∀ (front : List Nat) (last : Nat) (rest : List Nat),
    (∀ b ∈ front, 128 ≤ b) → last < 128 →
      readVarint (front ++ (last :: rest)) = some (front, last, rest)
  | [], last, rest, _, hlast => by
    -- No continuation byte: the first byte ends the varint.
    simp [readVarint, hlast]
  | b :: bs, last, rest, hcont, hlast => by
    -- One continuation byte: read it, then read on into the rest.
    have hb : ¬ b < 128 := by
      have := hcont b (List.mem_cons_self ..)
      omega
    have ih := readVarint_continuation bs last rest
      (fun x hx => hcont x (List.mem_cons_of_mem b hx)) hlast
    simp only [List.cons_append, readVarint, if_neg hb, ih]

/-- Read one canonical varint off the front: refused when the bytes end inside
    it, and refused when it is not the shortest encoding of its value — the two
    `read_leb128` refusals this model reaches. -/
def readLeb128 (bytes : List Nat) : Except LayoutError (Nat × List Nat) :=
  match readVarint bytes with
  | none => .error .truncated
  | some (front, last, rest) =>
    if last = 0 ∧ front ≠ [] then
      -- A zero group after another group names a value a shorter run already
      -- names, so two byte strings would name one piece.
      .error .varintNotMinimal
    else
      .ok (lebValue (front ++ [last]), rest)

/-- The canonical varint reads back as its value and as the bytes after it, so a
    header written and read again names the numbers it was written with. -/
theorem readLeb128_pushLeb128 (n : Nat) (rest : List Nat) :
    readLeb128 (pushLeb128 n ++ rest) = .ok (n, rest) := by
  -- Split the encoding into continuation bytes and a final byte, then read.
  obtain ⟨front, last, hsplit, hcont, hlast, hcanon⟩ := pushLeb128_shape n
  have hread : readVarint (pushLeb128 n ++ rest) = some (front, last, rest) := by
    rw [hsplit, List.append_assoc]
    exact readVarint_continuation front last rest hcont hlast
  have hnot : ¬ (last = 0 ∧ front ≠ []) := by
    -- A zero final group would mean no continuation byte and a zero value.
    rintro ⟨hzero, hne⟩
    rcases hcanon with hnil | hnz
    · have hz : [0] = front ++ [last] := by
        rw [← hsplit, hnil, pushLeb128.eq_def]
        simp
      have hlen : front.length = 0 := by
        have h := congrArg List.length hz
        simp only [List.length_cons, List.length_nil, List.length_append,
          List.length_singleton] at h
        omega
      exact hne (List.length_eq_zero_iff.mp hlen)
    · exact hnz hzero
  rw [readLeb128, hread]
  simp only [if_neg hnot, ← hsplit, lebValue_pushLeb128]

/-- A padded varint is refused: a run of continuation bytes followed by a zero
    group is not the shortest encoding of its value, so one piece never has two
    byte strings a reader would take as its header. -/
theorem padded_varint_refused (front : List Nat) (rest : List Nat)
    (hcont : ∀ b ∈ front, 128 ≤ b) (hne : front ≠ []) :
    readLeb128 (front ++ (0 :: rest)) = .error .varintNotMinimal := by
  -- Read the varint, then refuse it for the zero group it ends on.
  have hread := readVarint_continuation front 0 rest hcont (by decide : 0 < 128)
  rw [readLeb128, hread]
  exact if_pos (show 0 = 0 ∧ front ≠ [] from ⟨rfl, hne⟩)

/-- Two numbers with the same varint are the same number, so a varint never
    stands for two values. -/
theorem pushLeb128_injective (a b : Nat) (h : pushLeb128 a = pushLeb128 b) : a = b := by
  -- Reading the shared bytes back gives both values.
  have := congrArg lebValue h
  rwa [lebValue_pushLeb128, lebValue_pushLeb128] at this

/-! ## 3. A piece stored whole under its key -/

/-- The bytes a piece is stored as under its piece key: the version, the whole
    tag, then the piece's own bytes — `piece_layout.rs` `encode_whole`. -/
def encodeWhole (piece : List Nat) : List Nat := VERSION :: WHOLE :: piece

/-- The piece stored whole in `bytes`, refused when they are not one:
    `piece_layout.rs` `decode_whole`, whose last check is that the value fits one
    stored value. -/
def decodeWhole (bytes : List Nat) : Except LayoutError (List Nat) :=
  match bytes with
  | [] => .error .truncated
  | v :: rest =>
    if v == VERSION then
      match rest with
      | [] => .error .truncated
      | tag :: piece =>
        if tag == WHOLE then
          if piece.length + TAG_LEN ≤ CAP then .ok piece
          else .error (.tooBig (piece.length + TAG_LEN) CAP)
        else .error .notWhole
    else .error (.version v)

/-- A piece stored whole reads back as that piece whenever its bytes and tag fit
    one stored value, and is refused with the cap it passed otherwise: the round
    trip `decode_whole` and `encode_whole` promise each other. -/
theorem decodeWhole_encodeWhole (piece : List Nat) :
    decodeWhole (encodeWhole piece) =
      (if piece.length + TAG_LEN ≤ CAP then .ok piece
       else .error (.tooBig (piece.length + TAG_LEN) CAP)) := by
  -- The version and the whole tag are the ones written, so only the cap is
  -- left to decide.
  simp only [encodeWhole, decodeWhole, beq_self_eq_true, if_true]

/-- A whole piece under the cap reads back as itself, so a reader handed the
    bytes of a small piece is handed that piece. -/
theorem decode_encode_whole (piece : List Nat) (hfit : piece.length + TAG_LEN ≤ CAP) :
    decodeWhole (encodeWhole piece) = .ok piece := by
  -- The cap check cannot fire, because the piece and its tag fit the cap.
  rw [decodeWhole_encodeWhole, if_pos hfit]

/-- A whole piece past the cap is refused rather than read, so no stored value
    grows past what one key may hold. -/
theorem whole_past_the_cap_refused (piece : List Nat) (hover : ¬ piece.length + TAG_LEN ≤ CAP) :
    decodeWhole (encodeWhole piece) = .error (.tooBig (piece.length + TAG_LEN) CAP) := by
  -- The cap check fires, and it names the length it refused.
  rw [decodeWhole_encodeWhole, if_neg hover]

/-- Two pieces stored whole are the same piece when their stored bytes are the
    same bytes: the tag in front is the same for both, so the pieces behind it
    are equal byte for byte. -/
theorem encodeWhole_injective (a b : List Nat) (h : encodeWhole a = encodeWhole b) : a = b := by
  -- Strip the two tag bytes both values share.
  simp only [encodeWhole] at h
  exact (List.cons.inj (List.cons.inj h).2).2

/-! ## 4. A piece split into parts, and the header that names them -/

/-- The first byte of part `i`, which is where the parts before it end:
    `piece_layout.rs` `Placement::part_bytes`, whose start is `index * part_len`. -/
def partStart (i partLen : Nat) : Nat := i * partLen

/-- The end of part `i`: the next part's start, or the piece's end for the last
    part — `piece_layout.rs` `Placement::part_bytes`, whose end is
    `(index * part_len + part_len).min(len)`. -/
def partEnd (len i partLen : Nat) : Nat := min ((i + 1) * partLen) len

/-- The bytes of `bs` from `start` up to `stop`, which is what a part holds:
    `piece_layout.rs` `Placement::part_bytes` as a slice of the piece. -/
def slice (bs : List Nat) (start stop : Nat) : List Nat := (bs.drop start).take (stop - start)

/-- The bytes the header of a piece of `len` bytes is stored as: the version, the
    header tag, the length and the part length — `piece_layout.rs`
    `Header::encode`, which writes exactly those four in that order. -/
def headerBytes (len partLen : Nat) : List Nat :=
  VERSION :: HEADER :: (pushLeb128 len ++ pushLeb128 partLen)

/-- The checks a header's two numbers pass, in the code's own order: no trailing
    byte, a part length that is neither zero nor another number, a length inside
    the ceiling, and a length too long to be stored whole — `piece_layout.rs`
    `decode_header`, from the trailing-byte check to the `Whole` check. -/
def headerChecks (len partLen : Nat) (tail : List Nat) : Except LayoutError (Nat × Nat) :=
  if tail ≠ [] then .error (.trailing tail.length)
  else if partLen = 0 then .error .zeroPartLen
  else if partLen ≠ PART_LEN then .error (.partLen partLen)
  else if MAX_PIECE_LEN < len then .error (.tooBig len MAX_PIECE_LEN)
  else if fitsWhole len PART_LEN = true then .error (.whole len)
  else .ok (len, partLen)

/-- The length and part length a header names, after its tag has been read:
    `piece_layout.rs` `decode_header`, which reads the two varints and then
    checks them with `headerChecks`. -/
def decodeHeaderFields (rest : List Nat) : Except LayoutError (Nat × Nat) :=
  match readLeb128 rest with
  | .error e => .error e
  | .ok (len, rest') =>
    match readLeb128 rest' with
    | .error e => .error e
    | .ok (partLen, tail) => headerChecks len partLen tail

/-- The length and part length the bytes under a piece key name:
    `piece_layout.rs` `decode_header`, which reads the version and the tag first
    and then the two varints. -/
def decodeHeader (bytes : List Nat) : Except LayoutError (Nat × Nat) :=
  match bytes with
  | [] => .error .truncated
  | v :: rest =>
    if v == VERSION then
      match rest with
      | [] => .error .truncated
      | tag :: rest' => if tag == HEADER then decodeHeaderFields rest' else .error .notHeader
    else .error (.version v)

/-- The header checks pass exactly when nothing is left over, the part length is
    this format's, and the piece is split: the four conditions `decode_header`
    refuses a header for are the only four it refuses for. -/
theorem headerChecks_of_split (len partLen : Nat) (hpart : partLen = PART_LEN)
    (hbig : ¬ MAX_PIECE_LEN < len) (hwhole : fitsWhole len PART_LEN = false) :
    headerChecks len partLen [] = .ok (len, partLen) := by
  -- Nothing trails, the part length is the format's, and the piece is split.
  have htail : ¬ (([] : List Nat) ≠ []) := by simp
  have hpart0 : ¬ (partLen = 0) := by rw [hpart]; decide
  simp only [headerChecks, htail, if_false]
  rw [if_neg hpart0, if_neg (by rw [hpart]; simp : ¬ (partLen ≠ PART_LEN)), if_neg hbig]
  simp only [hwhole, Bool.false_eq_true, if_false]

/-- A varint with nothing after it reads back as its value and no rest, which
    is the case a header's last field is in: `read_leb128` returning the length
    it used. -/
theorem readLeb128_pushLeb128_nil (n : Nat) : readLeb128 (pushLeb128 n) = .ok (n, []) := by
  -- Read the varint and find no byte after it.
  have := readLeb128_pushLeb128 n []
  simpa using this

/-- The length and part length a header names, read off its two varints:
    `piece_layout.rs` `decode_header`, which reads the length then the part
    length and hands both to the checks. -/
theorem decodeHeaderFields_two (len partLen : Nat) :
    decodeHeaderFields (pushLeb128 len ++ pushLeb128 partLen) =
      headerChecks len partLen [] := by
  -- Both varints read back as the numbers they state, leaving no trailing byte.
  simp only [decodeHeaderFields, readLeb128_pushLeb128, readLeb128_pushLeb128_nil]

/-- A header of a split piece reads back as the length and part length it was
    written with: the round trip `decode_header` and `Header::encode` promise
    each other. -/
theorem decodeHeader_headerBytes (len : Nat) (hbig : ¬ MAX_PIECE_LEN < len)
    (hwhole : fitsWhole len PART_LEN = false) :
    decodeHeader (headerBytes len PART_LEN) = .ok (len, PART_LEN) := by
  -- The version and the header tag are the ones written, and the two varints
  -- read back as the numbers they state.
  have hfields : decodeHeaderFields (pushLeb128 len ++ pushLeb128 PART_LEN) =
      .ok (len, PART_LEN) := by
    rw [decodeHeaderFields_two]
    exact headerChecks_of_split len PART_LEN rfl hbig hwhole
  simp only [headerBytes, decodeHeader, beq_self_eq_true, if_true, hfields]

/-- A header is never read as a whole piece: its tag says it is a header, so the
    reader that expects a whole piece refuses it. -/
theorem header_is_never_a_whole_piece (len partLen : Nat) :
    decodeWhole (headerBytes len partLen) = .error .notWhole := by
  -- The tag byte is the header tag, which the whole-piece reader refuses.
  have htag : (HEADER == WHOLE) = false := by decide
  simp only [headerBytes, decodeWhole, beq_self_eq_true, if_true, htag, Bool.false_eq_true,
    if_false]

/-- A whole piece is never read as a header: its tag says it is a piece, so the
    reader that expects a header refuses it — even when the piece's own bytes
    start with bytes that would be a header. -/
theorem whole_piece_is_never_a_header (piece : List Nat) :
    decodeHeader (encodeWhole piece) = .error .notHeader := by
  -- The tag byte is the whole tag, which the header reader refuses.
  have htag : (WHOLE == HEADER) = false := by decide
  simp only [encodeWhole, decodeHeader, beq_self_eq_true, if_true, htag, Bool.false_eq_true,
    if_false]

/-- A header naming another part length is refused, so the parts of one piece are
    always cut at the format's part length and no header invents a second
    layout. -/
theorem other_part_len_refused (len partLen : Nat) (hzero : partLen ≠ 0)
    (hpart : partLen ≠ PART_LEN) :
    decodeHeader (headerBytes len partLen) = .error (.partLen partLen) := by
  -- The part length check is the first that fires.
  have htail : ¬ (([] : List Nat) ≠ []) := by simp
  have hfields : decodeHeaderFields (pushLeb128 len ++ pushLeb128 partLen) =
      .error (.partLen partLen) := by
    rw [decodeHeaderFields_two]
    simp only [headerChecks, htail, if_false]
    rw [if_neg hzero, if_pos hpart]
  simp only [headerBytes, decodeHeader, beq_self_eq_true, if_true, hfields]

/-- A header naming a length past the ceiling is refused, so no part count is
    asked to hold more bytes than a piece may be. -/
theorem header_past_the_ceiling_refused (len : Nat) (hbig : MAX_PIECE_LEN < len) :
    decodeHeader (headerBytes len PART_LEN) = .error (.tooBig len MAX_PIECE_LEN) := by
  -- Walk the checks up to the ceiling.
  have htail : ¬ (([] : List Nat) ≠ []) := by simp
  have hpart : ¬ (PART_LEN = 0) := by decide
  have hfields : decodeHeaderFields (pushLeb128 len ++ pushLeb128 PART_LEN) =
      .error (.tooBig len MAX_PIECE_LEN) := by
    rw [decodeHeaderFields_two]
    simp only [headerChecks, htail, if_false]
    rw [if_neg hpart, if_neg (by omega : ¬ (PART_LEN ≠ PART_LEN)), if_pos hbig]
  simp only [headerBytes, decodeHeader, beq_self_eq_true, if_true, hfields]

/-- A header naming a length that fits one stored value is refused: such a piece
    is stored whole, so a header for it would name parts that must not exist. -/
theorem header_of_a_whole_piece_refused (len : Nat)
    (hwhole : fitsWhole len PART_LEN = true) (hinside : len ≤ MAX_PIECE_LEN) :
    decodeHeader (headerBytes len PART_LEN) = .error (.whole len) := by
  -- Walk the checks up to the one that refuses a length stored whole.
  have htail : ¬ (([] : List Nat) ≠ []) := by simp
  have hpart : ¬ (PART_LEN = 0) := by decide
  have hbig : ¬ (MAX_PIECE_LEN < len) := by omega
  have hfields : decodeHeaderFields (pushLeb128 len ++ pushLeb128 PART_LEN) =
      .error (.whole len) := by
    rw [decodeHeaderFields_two]
    simp only [headerChecks, htail, if_false]
    rw [if_neg hpart, if_neg (by omega : ¬ (PART_LEN ≠ PART_LEN)), if_neg hbig, if_pos hwhole]
  simp only [headerBytes, decodeHeader, beq_self_eq_true, if_true, hfields]

/-- The bytes of a header are never read as a whole piece, whatever length they
    name: no header ever stands for a piece's own bytes. -/
theorem header_is_not_a_whole_piece (len partLen : Nat) :
    ∀ piece : List Nat, decodeWhole (headerBytes len partLen) ≠ .ok piece := by
  -- The whole-piece reader refuses the header tag outright.
  rw [header_is_never_a_whole_piece]
  intro piece hpiece
  exact Except.noConfusion hpiece

/-! ## 5. Where a piece is placed, and how its parts tile it -/

/-- Where a piece is stored: whole under its piece key, or split at the format's
    part length — `piece_layout.rs` `place` and `Placement`. -/
structure Placement where
  /-- Whether the piece is stored whole under its piece key. -/
  whole : Bool
  /-- The length of the piece. -/
  len : Nat
  /-- The bytes each part holds. -/
  partLen : Nat

/-- Where a piece of `len` bytes is placed: whole when its tag and bytes fit one
    stored value, split at `PART_LEN` when they do not — `piece_layout.rs`
    `place` and `place_at`. -/
def place (len : Nat) : Placement :=
  if fitsWhole len CAP then ⟨true, len, PART_LEN⟩ else ⟨false, len, PART_LEN⟩

/-- Whether a piece of `len` bytes is stored whole under its piece key:
    `piece_layout.rs` `place`, which asks `fits_whole` against the cap. -/
theorem place_iff (len : Nat) : (place len).whole = true ↔ len + TAG_LEN ≤ CAP := by
  -- Both sides are the same comparison against the cap.
  simp only [place, fitsWhole, decide_eq_true_eq]
  split <;> simp_all

/-- The bytes part `i` of a placement holds; a whole piece has no parts, and an
    index past the parts it has holds nothing — `piece_layout.rs`
    `Placement::part_bytes`, which answers `0..0` for `Placement::Whole` and for
    an index at or past `count`. -/
def partBytes (p : Placement) (i : Nat) : Nat × Nat :=
  if p.whole then (0, 0)
  else if partCount p.len p.partLen ≤ i then (0, 0)
  else (partStart i p.partLen, partEnd p.len i p.partLen)

/-- A piece stored whole has no parts: every part of it holds nothing, which is
    why a reader of a whole piece asks it for no part at all. -/
theorem whole_piece_has_no_parts (p : Placement) (i : Nat) (hwhole : p.whole = true) :
    partBytes p i = (0, 0) := by
  -- The whole case of the reader answers the empty range.
  simp only [partBytes, hwhole, if_true]

/-- An index past the parts a split piece has holds nothing, so a reader never
    asks the store for a part the piece does not have — `piece_layout.rs`
    `Placement::part_bytes`, whose `index >= count` arm answers `0..0`. -/
theorem part_past_the_count_is_empty (len partLen : Nat) (i : Nat)
    (hi : partCount len partLen ≤ i) :
    partBytes ⟨false, len, partLen⟩ i = (0, 0) := by
  -- The index is past the count, so the reader answers the empty range.
  simp only [partBytes, hi, if_true]
  rfl

/-- A nonzero part length gives a piece of nonzero bytes at least one part, so a
    piece that cannot be stored whole always has a part to write. -/
theorem part_count_pos (len partLen : Nat) (hlen : 0 < len) (hpart : 0 < partLen) :
    0 < partCount len partLen := by
  -- Rounding a positive length up cannot give nothing.
  simp only [partCount]
  exact Nat.div_pos (by omega) hpart

/-- The parts a piece is cut into cover all of it: the piece's length fits the
    bytes its parts hold. -/
theorem part_count_covers (len partLen : Nat) (hpart : 0 < partLen) :
    len ≤ partCount len partLen * partLen := by
  -- The count is the division rounded up, so one more part reaches past the end.
  have hlt : (len + partLen - 1) / partLen < (len + partLen - 1) / partLen + 1 :=
    Nat.lt_succ_self _
  have hstep : len + partLen - 1 < ((len + partLen - 1) / partLen + 1) * partLen :=
    (Nat.div_lt_iff_lt_mul hpart).mp hlt
  have hsucc : ((len + partLen - 1) / partLen + 1) * partLen =
      (len + partLen - 1) / partLen * partLen + partLen := Nat.succ_mul _ _
  simp only [partCount]
  omega

/-- The parts before the last one end inside the piece: every part but the last
    holds its full part length of the piece's own bytes. -/
theorem part_count_tight (len partLen : Nat) (hlen : 0 < len) (hpart : 0 < partLen) :
    (partCount len partLen - 1) * partLen < len := by
  -- One part fewer than the count is a division that cannot reach the end.
  have hle : partCount len partLen * partLen ≤ len + partLen - 1 := by
    simp only [partCount]
    exact Nat.div_mul_le_self _ _
  have hpos : 0 < partCount len partLen := part_count_pos len partLen hlen hpart
  have hpred : (partCount len partLen - 1).succ = partCount len partLen :=
    Nat.succ_pred_eq_of_pos hpos
  have hw : (partCount len partLen - 1) * partLen + partLen =
      partCount len partLen * partLen := by
    rw [← Nat.succ_mul, hpred]
  omega

/-- A part ends inside the piece, so no part holds bytes the piece does not
    have. -/
theorem part_end_le_len (len i partLen : Nat) : partEnd len i partLen ≤ len := by
  -- The end is capped at the piece's length.
  simp only [partEnd]
  exact Nat.min_le_right _ _

/-- A part never runs past where the next part starts, so no byte of the piece is
    in two parts. -/
theorem part_end_le_next_start (len i partLen : Nat) :
    partEnd len i partLen ≤ partStart (i + 1) partLen := by
  -- The end is at most where the next part starts.
  simp only [partEnd, partStart]
  exact Nat.min_le_left _ _

/-- The last part ends at the piece's end, so the parts hold every byte of the
    piece and nothing past it. -/
theorem part_end_last (len partLen : Nat) (hlen : 0 < len) (hpart : 0 < partLen) :
    partEnd len (partCount len partLen - 1) partLen = len := by
  -- The count's last part starts before the end and reaches past it.
  have hcover := part_count_covers len partLen hpart
  have hpos : 0 < partCount len partLen := part_count_pos len partLen hlen hpart
  have hstep : partCount len partLen - 1 + 1 = partCount len partLen := by omega
  simp only [partEnd, hstep]
  exact Nat.min_eq_right hcover

/-- Taking then dropping is the same as taking further: two runs of bytes laid
    end to end are the longer run. -/
theorem take_add : ∀ (bs : List Nat) (a b : Nat),
    bs.take a ++ (bs.drop a).take b = bs.take (a + b)
  | [], _, _ => by simp
  | _ :: _, 0, _ => by simp
  | _ :: bs, a + 1, b => by
    -- Peel one byte off the front of both sides.
    have ih := take_add bs a b
    rw [List.take_succ_cons, List.drop_succ_cons, Nat.succ_add, List.take_succ_cons]
    exact congrArg (_ :: ·) ih

/-- The parts taken in order up to `k` are the piece's first `k` parts' worth of
    bytes: each part is the run between its own start and end, and the runs are
    laid end to end. -/
theorem tiling_walk (piece : List Nat) (partLen : Nat) (hlen : 0 < piece.length)
    (hpart : 0 < partLen) (k : Nat) (hk : k ≤ partCount piece.length partLen) :
    ((List.range k).map
        (fun i => (piece.drop (i * partLen)).take
          (min ((i + 1) * partLen) piece.length - i * partLen))).flatten
      = piece.take (min (k * partLen) piece.length) := by
  -- Walk the parts, one at a time.
  induction k with
  | zero =>
    -- No parts yet holds no bytes.
    simp
  | succ k ih =>
    -- One more part, laid after the ones already taken.
    have hk' : k ≤ partCount piece.length partLen := by omega
    have htight := part_count_tight piece.length partLen hlen hpart
    have hle : k ≤ partCount piece.length partLen - 1 := by omega
    have hlt : k * partLen < piece.length :=
      Nat.lt_of_le_of_lt (Nat.mul_le_mul_right partLen hle) htight
    have hmin : min (k * partLen) piece.length = k * partLen := Nat.min_eq_left (by omega)
    have hsucc : (k + 1) * partLen = k * partLen + partLen := Nat.succ_mul _ _
    have hstart : k * partLen ≤ min (k * partLen + partLen) piece.length :=
      Nat.le_min.mpr ⟨by omega, by omega⟩
    have hsplit : k * partLen + (min (k * partLen + partLen) piece.length - k * partLen) =
        min (k * partLen + partLen) piece.length := Nat.add_sub_cancel' hstart
    have htake : piece.take (min (k * partLen) piece.length) ++
        (piece.drop (k * partLen)).take
          (min (k * partLen + partLen) piece.length - k * partLen)
        = piece.take (min (k * partLen + partLen) piece.length) := by
      -- The run already taken and the next part are one run up to its end.
      rw [hmin, take_add, hsplit]
    rw [List.range_succ, List.map_append, List.flatten_append, ih hk']
    simp only [List.map_singleton, List.flatten_singleton, hsucc]
    exact htake

/-- Reassembling the parts of a split piece gives the piece: every byte of the
    piece is in exactly one part, and the parts taken in order are the piece. -/
theorem parts_reassemble (piece : List Nat) (partLen : Nat) (hlen : 0 < piece.length)
    (hpart : 0 < partLen) :
    ((List.range (partCount piece.length partLen)).map
        (fun i => slice piece (partStart i partLen) (partEnd piece.length i partLen))).flatten
      = piece := by
  -- At the count the parts reach past the piece's end, so they cover all of it.
  have hwalk := tiling_walk piece partLen hlen hpart (partCount piece.length partLen)
    (Nat.le_refl _)
  have hcover := part_count_covers piece.length partLen hpart
  simp only [slice, partStart, partEnd]
  rw [hwalk, Nat.min_eq_right hcover, List.take_length]

end PieceLayout

#print axioms PieceLayout.part_len_is_the_formats
#print axioms PieceLayout.cap_is_the_part_len
#print axioms PieceLayout.lebValue_pushLeb128
#print axioms PieceLayout.pushLeb128_shape
#print axioms PieceLayout.readVarint_continuation
#print axioms PieceLayout.readLeb128_pushLeb128
#print axioms PieceLayout.padded_varint_refused
#print axioms PieceLayout.pushLeb128_injective
#print axioms PieceLayout.decodeWhole_encodeWhole
#print axioms PieceLayout.decode_encode_whole
#print axioms PieceLayout.whole_past_the_cap_refused
#print axioms PieceLayout.encodeWhole_injective
#print axioms PieceLayout.headerChecks_of_split
#print axioms PieceLayout.decodeHeader_headerBytes
#print axioms PieceLayout.header_is_never_a_whole_piece
#print axioms PieceLayout.whole_piece_is_never_a_header
#print axioms PieceLayout.other_part_len_refused
#print axioms PieceLayout.header_past_the_ceiling_refused
#print axioms PieceLayout.header_of_a_whole_piece_refused
#print axioms PieceLayout.place_iff
#print axioms PieceLayout.part_past_the_count_is_empty
#print axioms PieceLayout.whole_piece_has_no_parts
#print axioms PieceLayout.part_count_pos
#print axioms PieceLayout.part_count_covers
#print axioms PieceLayout.part_count_tight
#print axioms PieceLayout.part_end_le_len
#print axioms PieceLayout.part_end_le_next_start
#print axioms PieceLayout.part_end_last
#print axioms PieceLayout.parts_reassemble
